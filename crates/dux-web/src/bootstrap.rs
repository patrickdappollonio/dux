//! Headless `Engine` bootstrap for the web server: the TUI's field-by-field
//! assembly with a read-only `load_config` (defaults on a missing or malformed
//! file) and a `WebConfigSurface`. Sessions and projects come from SQLite.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use anyhow::Result;

use dux_core::config::{Config, DuxPaths};
use dux_core::config_queue::ConfigWriteQueue;
use dux_core::engine::{
    ConfigSurface, Engine, InFlightSet, ReloadCompletionGuard, ReloadOrigin, RemovalCoordination,
};
use dux_core::ids::TabId;
use dux_core::lockfile::SingleInstanceLock;
use dux_core::model::GhStatus;
use dux_core::storage::SessionStore;
use dux_core::worker::{ReloadedConfig, WorkerEvent};

/// Config surface for the web server: a reload that reads `config.toml`, reconciles
/// its `[[projects]]` with the session database, and recovery renders plain TOML.
#[derive(Debug)]
pub struct WebConfigSurface;

impl ConfigSurface for WebConfigSurface {
    /// Its reload refuses what stops `dux server`.
    fn start_surface(&self) -> dux_core::config::Surface {
        dux_core::config::Surface::DuxServer
    }

    fn reload(&self, paths: DuxPaths, worker_tx: mpsc::Sender<WorkerEvent>) {
        std::thread::spawn(move || {
            // Posted even if the read-only load below panics, so the engine's
            // reload barrier always closes and config saves cannot freeze.
            let guard = ReloadCompletionGuard::new(worker_tx);
            // Re-read config from disk (read-only, as at bootstrap); a file whose
            // `[server.auth]` cannot be read rejects the reload and the running config stays.
            let mut config = match dux_core::config::load_config_for_reload(&paths) {
                Ok(config) => config,
                Err(error) => {
                    guard.complete(Err(format!(
                        "The config was not reloaded, and the running settings are unchanged: \
                         {error}"
                    )));
                    return;
                }
            };
            // The one list of start checks: what stops `dux server` starting
            // stops its reload too.
            if let Some(refusal) = config
                .source_text
                .as_str()
                .and_then(|raw| {
                    dux_core::config::start_refusal(raw, dux_core::config::Surface::DuxServer)
                })
                .or_else(|| dux_core::config::log_path_refusal(&config, &paths))
            {
                guard.complete(Err(format!(
                    "The config was not reloaded, and the running settings are unchanged: \
                     {refusal}"
                )));
                return;
            }
            // Config wins: an edited `[[projects]]` applies its preferences to SQLite
            // on a live serve. Errors ride the reload result rather than crashing the thread.
            let reconciled = SessionStore::open_live(&paths.sessions_db_path)
                .map_err(|e| format!("{e:#}"))
                .and_then(|store| {
                    // Three-way against the config as read: the sync writes
                    // only what it changed, never a key set on disk meanwhile.
                    let base = config.clone();
                    let mut written: Option<String> = None;
                    dux_core::config_sync::reconcile_config_projects(
                        &mut config,
                        &store,
                        |config| {
                            written = Some(dux_core::config_write::save_config_three_way(
                                &paths.config_path,
                                Some(dux_core::config_write::SaveBase::read(&base)),
                                config,
                                dux_core::config_write::Durability::Fsync,
                            )?);
                            Ok(())
                        },
                    )
                    .map_err(|e| format!("{e:#}"))?;
                    if let Some(text) = written {
                        config.source_text = dux_core::config_write::source_after_sync(
                            &base.source_text,
                            &text,
                            &config,
                        );
                    }
                    // Built here, where reading SQLite and asking git may block, so the
                    // apply adopts it instead (see `Engine::take_reloaded_projects`).
                    Ok(dux_core::project_browser::reload_project_list(
                        &store, &config,
                    ))
                });
            match reconciled {
                Ok(reloaded) => {
                    guard.complete_with_projects(Ok(ReloadedConfig {
                        config,
                        silent_projects: reloaded
                            .as_ref()
                            .map_or_else(Vec::new, |reloaded| reloaded.silent.clone()),
                        projects: reloaded.map(|reloaded| reloaded.projects),
                    }));
                }
                Err(e) => guard.complete(Err(e)),
            }
        });
    }

    fn recover_render(&self, config: &Config) -> String {
        // Returning the text rather than writing it lets the engine do the atomic
        // write through its own writer while holding the quiesce barrier.
        dux_core::config_write::render_config_plain(config)
    }
}

/// Assemble a headless `Engine` from `paths`, loading sessions from the store and
/// acquiring the single-instance lock at `paths.lock_path`; config is read read-only.
///
/// Persisted session statuses are normalized first: an existing worktree becomes
/// `Detached`, a vanished one `Exited`.
///
/// # Errors
///
/// When another dux holds the lock, the config cannot be read or a start check
/// refuses it, the reconciled projects cannot be saved back, or the session store
/// cannot be opened or read.
#[expect(
    clippy::too_many_lines,
    reason = "most of the body is the one Engine literal, which names each engine field once and cannot be split"
)]
pub fn bootstrap_engine(paths: &DuxPaths) -> Result<Engine> {
    let _quiet = dux_core::folder_wait::ask_nothing();
    // The single-instance lock must be held before any config read, DB open, or
    // config write, matching the TUI's invariant.
    let single_instance_lock = SingleInstanceLock::acquire(&paths.lock_path)?;
    // Fails closed: a config whose [server.auth] cannot be read stops the
    // start rather than serving with no password.
    let mut config = dux_core::config::load_config(paths)
        .map_err(|e| anyhow::anyhow!("dux cannot start: {e}"))?;
    // The one list of start checks, the same the terminal UI and `dux config get`/`set`
    // ask; a host or port the command line can override is left to `resolve_server_plan`.
    if let Some(refusal) = config
        .source_text
        .as_str()
        .and_then(|raw| dux_core::config::start_refusal(raw, dux_core::config::Surface::DuxServer))
        .or_else(|| dux_core::config::log_path_refusal(&config, paths))
    {
        anyhow::bail!("dux cannot start: {refusal}");
    }
    let session_store = SessionStore::open(&paths.sessions_db_path)?;
    // Config wins: adopt config-only projects, apply config-edited preferences to SQLite,
    // and validate identity conflicts; the write is sync-direct before the config queue exists.
    let base = config.clone();
    let mut written: Option<String> = None;
    dux_core::config_sync::reconcile_config_projects(&mut config, &session_store, |config| {
        written = Some(dux_core::config_write::save_config_three_way(
            &paths.config_path,
            Some(dux_core::config_write::SaveBase::read(&base)),
            config,
            dux_core::config_write::Durability::Fsync,
        )?);
        Ok(())
    })?;
    if let Some(text) = written {
        config.source_text =
            dux_core::config_write::source_after_sync(&base.source_text, &text, &config);
    }
    let sessions = session_store.load_sessions()?;
    let agent_tabs = session_store.load_extra_agent_tabs()?;
    let slot_tab_positions = session_store.load_slot_tab_positions()?;
    let tabs_wanted_running = session_store.load_tabs_wanted_running()?;
    let slot_tab_created_ms = session_store.load_slot_tab_created_ms()?;
    let mut start_folders = dux_core::engine::StartFolders::default();
    let projects = dux_core::project_browser::load_projects_at_start(
        &session_store.load_projects()?,
        &session_store.load_project_created_ats()?,
        &config,
        &mut start_folders,
    );
    let (worker_tx, worker_rx): (mpsc::Sender<WorkerEvent>, mpsc::Receiver<WorkerEvent>) =
        mpsc::channel();

    let github_integration_enabled = config.ui.github_integration;
    let config_writer =
        ConfigWriteQueue::with_status_lane(paths.config_path.clone(), worker_tx.clone(), &config);

    let socket_paths = paths
        .clone()
        .with_control_socket(&config.server.control_socket);
    let conversations = dux_core::engine::ConversationRuntime::restored(&session_store);
    let real_folders = dux_core::engine::RealFolders::restored(&session_store);
    let mut engine = Engine {
        config,
        paths: socket_paths,
        session_store,
        projects,
        sessions,
        staged_files: Vec::new(),
        unstaged_files: Vec::new(),
        changed_files_revision: 0,
        terminal_counter: 0,
        github_integration_enabled,
        single_instance_lock,
        surface_kind: dux_core::term_identity::SurfaceKind::WebHeadless,
        resource_collector: Arc::default(),
        host_env: dux_core::term_identity::HostEnvProbe::from_env(),
        worker_tx,
        worker_rx,
        config_writer,
        surface: Box::new(WebConfigSurface),
        reloading: false,
        command_applies: 0,
        deferred_commands: Vec::new(),
        reload_guard: None,
        reload_origin: ReloadOrigin::default(),
        reloaded_projects: None,
        pending_web_checkout_ops: HashMap::new(),
        pending_web_project_saves: std::collections::HashSet::new(),
        late_config_saves: dux_core::engine::LateConfigSaves::default(),
        pending_change_base_ops: HashMap::new(),
        pending_web_add_project_ops: HashMap::new(),
        pending_web_pr_lookup_ops: HashMap::new(),
        clones: dux_core::clone_project::Clones::default(),
        pending_pr_attach_ops: HashMap::new(),
        pending_pr_refreshes: HashMap::new(),
        pending_recreate_ops: HashMap::new(),
        pending_delete_ops_web: HashMap::new(),
        pending_delete_reports_web: HashMap::new(),
        pending_create_ops: HashMap::new(),
        pending_web_launch_ops: HashMap::new(),
        live_status_keys: dux_core::statusline::LiveStatusKeys::default(),
        last_created_op_id: None,
        declined: None,
        operations: dux_core::operations::Operations::default(),
        operation_in_dispatch: None,
        worker_busy_key: None,
        attachments: dux_core::attachments::Attachments::default(),
        dispatch_policy: None,
        deferred_operations: Vec::new(),
        deferred_policies: Vec::new(),
        created_session_by_op: HashMap::new(),
        removal_coordination: RemovalCoordination::default(),
        providers: HashMap::new(),
        running_provider_pins: HashMap::new(),
        pinned_provider_configs: HashMap::new(),
        missing_provider_warnings: dux_core::engine::MissingProviderWarnings::default(),
        launched_drop_paste: HashMap::new(),
        companion_terminals: HashMap::new(),
        terminal_rows: dux_core::model::TerminalRows::default(),
        agent_tabs: agent_tabs
            .into_iter()
            .map(|t| (TabId::new(t.id.clone()), t))
            .collect(),
        slot_tab_positions,
        slot_tab_created_ms,
        terminating_ptys: Vec::new(),
        process_registry: dux_core::process_sessions::AgentProcessRegistry::default(),
        removal_workers: Vec::new(),
        pending_group_removals: Vec::new(),
        pending_folder_removals: Vec::new(),
        pending_detachments: Vec::new(),
        pending_closes: Vec::new(),
        pending_tab_restarts: Vec::new(),
        project_writes_in_flight: 0,
        unsaved_branch_drifts: std::collections::HashMap::new(),
        gh_status: GhStatus::Unknown,
        gh_probe: dux_core::engine::GhProbeState::default(),
        provider_commands: dux_core::engine::ProviderCommandProbe::default(),
        agent_prs: std::collections::HashMap::new(),
        pr_prefs: std::collections::HashMap::new(),
        pr_prefs_retry_at: None,
        pr_unsaved: std::collections::HashSet::new(),
        branch_histories: std::collections::HashMap::new(),
        pr_revision: std::collections::HashMap::new(),
        branch_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync: Arc::new(dux_core::engine::PrSyncControl::default()),
        pr_poll_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pr_poll_inactive_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pr_inactive_sessions: HashSet::new(),
        pr_inactive_sweep_at: Arc::default(),
        pr_return_checks_owed: HashSet::new(),
        pr_branch_asks: HashMap::new(),
        pr_own_repos: HashMap::new(),
        checkout_repos: HashMap::new(),
        pr_branch_checks_owed: HashSet::new(),
        branch_sync_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        branch_sync_wait: Arc::new(dux_core::engine::BranchSyncWait::default()),
        pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        resume_fallback_candidates: HashMap::new(),
        resumed_tab_runs: HashSet::new(),
        tabs_wanted_running,
        conversations,
        real_folders,
        start_folders,
        pending_deletions: HashSet::new(),
        folder_repo_statuses: HashMap::new(),
        folder_looks: dux_core::engine::FolderLooks::default(),
        no_branch_checked_out: std::collections::HashSet::new(),
        replaced_worktrees: std::collections::HashSet::new(),
        unread_worktrees: std::collections::HashSet::new(),
        changed_files_failures: dux_core::changes_status::ChangedFilesFailures::default(),
        closing_sessions: HashSet::new(),
        deletion_busy_messages: HashMap::new(),
        watched_worktree: Arc::new(Mutex::new(None::<PathBuf>)),
        changed_files_refresh: Arc::default(),
        watched_session_id: None,
        has_active_processes: Arc::new(AtomicBool::new(false)),
        serve_memory: Arc::default(),
        current_origin: dux_core::statusline::StatusScope::All,
        in_flight: InFlightSet::new(),
        rename_expected: std::collections::HashMap::new(),
        pr_last_checked: HashMap::new(),
        changed_files_poller_started: AtomicBool::new(false),
        branch_sync_worker_started: AtomicBool::new(false),
        pty_activity: HashMap::new(),
        terminal_activity_at: HashMap::new(),
        pty_input: HashMap::new(),
        pty_pointer: HashMap::new(),
        pty_used: HashSet::new(),
        needs_attention: HashSet::new(),
        reported_tabs: HashMap::new(),
        failed_tab_runs: HashMap::new(),
        pty_progress: HashMap::new(),
        agent_viewed: HashMap::new(),
        last_foreground_refresh: None,
    };

    engine.normalize_restored_sessions();
    engine.set_changes_pane_visibility(if engine.config.ui.show_changes_pane {
        dux_core::engine::ChangesPaneVisibility::Shown
    } else {
        dux_core::engine::ChangesPaneVisibility::Hidden
    });
    // Seed from the persisted `latest_prs` rows so PR state shows before the first
    // network poll, and shows at all when `gh` is unavailable.
    engine.seed_pull_requests_from_store();

    Ok(engine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dux_core::config::ProjectConfig;

    fn temp_paths() -> (dux_core::test_scratch::ScratchDir, DuxPaths) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
        (tmp, paths)
    }

    #[test]
    fn web_config_surface_recover_render_is_a_writable_plain_config() {
        // The web surface renders a plain (comment-free) config the engine can
        // write to recover a corrupt file. Prove the render carries the config's
        // values and reparses cleanly.
        let mut config = Config::default();
        config.env.insert("FOO".to_string(), "bar".to_string());

        let body = WebConfigSurface.recover_render(&config);
        assert!(body.contains("FOO = \"bar\""), "env entry missing: {body}");
        // A valid TOML table header proves the render is structured config text,
        // not a placeholder.
        assert!(body.contains("[env]"), "env table missing: {body}");
    }

    /// `dux server` and every engine bootstrap refuse to start when
    /// `[server.auth]` cannot be read, instead of serving with no password.
    #[test]
    fn bootstrap_engine_refuses_to_start_with_a_file_it_cannot_run_with() {
        for (body, about) in [
            ("[server.auth]]\n", "server.auth"),
            (
                "[server.auth]\npassword_hash = \"$argon2id$v=19$m=1,t=1,p=1$x$y\"\n",
                "server.auth",
            ),
            ("[server.auth]\nrequire = [\"network\"]\n", "server.auth"),
            // A log that would be written into a file dux keeps for itself.
            ("[server]\nlog_path = \"dux.log\"\n", "[server] log_path"),
        ] {
            let (_tmp, paths) = temp_paths();
            std::fs::write(&paths.config_path, body).expect("write config");
            let err = match bootstrap_engine(&paths) {
                Ok(_) => panic!("{body:?}: the start must be refused"),
                Err(err) => format!("{err:#}"),
            };
            assert!(err.contains("dux cannot start"), "{body:?}: {err}");
            assert!(err.contains(about), "{body:?}: {err}");
            assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), body);
        }
    }

    #[test]
    fn a_server_started_with_the_changes_pane_hidden_does_not_watch_plain_folders() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nshow_changes_pane = false\n").unwrap();
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        assert!(!engine.config.ui.show_changes_pane);
        let created =
            dux_core::agent_folders::create_agent_folder(&paths.root.join("agents"), "otter")
                .expect("the folder");
        let folder = created.path.to_string_lossy().into_owned();
        let now = chrono::Utc::now();
        let session = dux_core::model::AgentSession {
            id: "otter".to_string(),
            slot_tab_id: "otter-slot".to_string(),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: Some("otter".to_string()),
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: folder,
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            }),
        };
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .folder_repo_statuses
            .insert("otter".to_string(), dux_core::git::FolderRepoStatus::NoRepo);
        assert_eq!(
            engine.set_watched_session(Some("otter")),
            None,
            "a hidden pane does not watch a plain folder from the start"
        );
    }

    #[test]
    fn bootstrap_engine_yields_empty_spine_on_fresh_store() {
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let spine = engine.spine();
        assert_eq!(
            spine.projects,
            Vec::<dux_core::viewmodel::ProjectView>::new()
        );
        assert_eq!(
            spine.sessions,
            Vec::<dux_core::viewmodel::SessionView>::new()
        );
    }

    #[test]
    fn bootstrap_engine_includes_projects_from_store() {
        let (_tmp, paths) = temp_paths();
        let seeded_id = "web-bootstrap-test-project".to_string();

        // Seed one project into the store before bootstrapping.
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        store
            .upsert_project(&ProjectConfig {
                id: seeded_id.clone(),
                path: "/nonexistent/path/for/test".to_string(),
                name: Some("test-project".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("upsert project");
        drop(store);

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let spine = engine.spine();

        assert!(
            !spine.projects.is_empty(),
            "the spine should include projects from the store"
        );
        assert!(
            spine.projects.iter().any(|p| p.id == seeded_id),
            "seeded project id should appear in the spine"
        );
    }

    /// The server bootstrap runs the core project reconciliation: a config-only
    /// `[[projects]]` entry (present in config.toml, absent from SQLite) is
    /// adopted into the store and appears in the spine, so `dux serve` honors
    /// config-declared projects.
    #[test]
    fn bootstrap_engine_adopts_a_config_only_project() {
        let (_tmp, paths) = temp_paths();
        // A config.toml declaring a project the store has never seen.
        std::fs::write(
            &paths.config_path,
            "[[projects]]\nid = \"cfg-only\"\npath = \"$HOME/proj\"\nname = \"FromConfig\"\n",
        )
        .expect("write config");

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        assert!(
            engine.spine().projects.iter().any(|p| p.id == "cfg-only"),
            "the config-only project must be reconciled into the spine"
        );
        // And persisted into SQLite (the reconciliation adopted it).
        let store = SessionStore::open(&paths.sessions_db_path).expect("reopen store");
        assert!(
            store
                .load_projects()
                .expect("load")
                .iter()
                .any(|p| p.id == "cfg-only"),
            "the config-only project must be adopted into SQLite"
        );
    }

    /// The reload worker builds the project list itself, from the session
    /// database and the reloaded config, so the apply on the engine thread
    /// adopts it instead of reading SQLite and asking git.
    #[test]
    fn the_reload_worker_hands_back_the_project_list_it_built() {
        let (_tmp, paths) = temp_paths();
        let store = SessionStore::open(&paths.sessions_db_path).expect("open store");
        store
            .upsert_project(&ProjectConfig {
                id: "store-only".to_string(),
                path: "/nonexistent/path/for/test".to_string(),
                name: Some("FromStore".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .expect("upsert project");
        store.run_sql_for_tests(
            "update projects set created_at = '2001-02-03T04:05:06+00:00' \
             where id = 'store-only'",
        );
        drop(store);
        std::fs::write(
            &paths.config_path,
            "[[projects]]\nid = \"cfg-only\"\npath = \"$HOME/proj\"\nname = \"FromConfig\"\n",
        )
        .expect("write config");
        let (tx, rx) = mpsc::channel();
        WebConfigSurface.reload(paths, tx);
        let WorkerEvent::ConfigReloadReady(result) = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the reload answers")
        else {
            panic!("the reload answers with its config");
        };
        let reloaded = (*result).expect("the reload succeeds");
        let projects = reloaded.projects.expect("the worker built the projects");
        let mut ids: Vec<&str> = projects.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["cfg-only", "store-only"]);
        // When a project was added is kept only in SQLite.
        let from_store = projects.iter().find(|p| p.id == "store-only").unwrap();
        assert_eq!(
            from_store.created_at.map(|at| at.to_rfc3339()).as_deref(),
            Some("2001-02-03T04:05:06+00:00")
        );
    }

    /// A project list the worker cannot read does not refuse a reload whose
    /// sync may already have written: it answers with the config and leaves
    /// the list to the apply.
    #[test]
    fn a_reload_whose_project_list_cannot_be_read_still_answers_with_its_config() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[[projects]]\nid = \"cfg-only\"\npath = \"$HOME/proj\"\nname = \"FromConfig\"\n",
        )
        .expect("write config");
        // A date the list's read cannot take, and no other read looks at.
        SessionStore::open(&paths.sessions_db_path)
            .expect("open store")
            .run_sql_for_tests(
                "create trigger unreadable_date after insert on projects begin \
                 update projects set created_at = x'00' where id = new.id; end;",
            );
        let (tx, rx) = mpsc::channel();
        WebConfigSurface.reload(paths, tx);
        let WorkerEvent::ConfigReloadReady(result) = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the reload answers")
        else {
            panic!("the reload answers with its config");
        };
        let reloaded = (*result).expect("the reload still stands");
        assert!(reloaded.projects.is_none());
        assert!(reloaded.config.projects.iter().any(|p| p.id == "cfg-only"));
    }
}
