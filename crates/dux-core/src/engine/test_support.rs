//! Shared test fixtures for engine submodule unit tests. Test-only.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};

use crate::test_scratch::ScratchDir;
use chrono::Utc;

use crate::config::DuxPaths;
use crate::engine::Engine;
use crate::lockfile::SingleInstanceLock;
use crate::model::{
    AgentSession, AgentTab, GhStatus, Project, ProjectBranchStatus, ProviderKind, SessionStatus,
};
use crate::pty::PtyClient;
use crate::storage::SessionStore;

/// Construct a minimally-wired `Engine` for tests, alongside the scratch
/// directory that backs its on-disk state, removed with retries on drop.
pub(crate) fn test_engine() -> (Engine, ScratchDir) {
    let tmp = ScratchDir::new();
    let engine = test_engine_at(tmp.path());
    // The process registry's writer thread and its prune outlive the test: what they were
    // handed is written before the folder goes, and nothing after, so neither writes into the
    // folder as it is removed.
    let registry = engine.process_registry.clone();
    tmp.stop_before_removal(move || {
        if registry.stop_saving_for_tests(std::time::Duration::from_secs(10)) {
            Ok(())
        } else {
            Err("the process registry was still saving when the test's folder went".to_string())
        }
    });
    (engine, tmp)
}

/// An engine over the state under `root`; a second call on the same root, once
/// the first is dropped, is the next start of dux on that config directory.
#[expect(
    clippy::too_many_lines,
    reason = "one field initializer per Engine field, the test twin of the production constructor"
)]
pub(crate) fn test_engine_at(root: &std::path::Path) -> Engine {
    let root = root.to_path_buf();
    let paths = DuxPaths {
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
        root: root.clone(),
    };
    std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
    let session_store = SessionStore::open(&paths.sessions_db_path).expect("session store");
    // As every start does, so the links above a managed worktree are known.
    let _ = crate::folder_wait::place_now(&paths.worktrees_root);
    let real_folders = crate::engine::RealFolders::restored(&session_store);
    let single_instance_lock =
        SingleInstanceLock::acquire(&paths.lock_path).expect("single-instance lock");
    let (worker_tx, worker_rx) = mpsc::channel();
    let config_writer = crate::config_queue::ConfigWriteQueue::with_status_lane(
        paths.config_path.clone(),
        worker_tx.clone(),
        &crate::config::Config::default(),
    );
    let engine = Engine {
        // Stock provider names, harmless commands: a test that launches an agent
        // must never exec the developer's real CLI.
        config: crate::test_provider::harmless_config(),
        paths,
        session_store,
        projects: Vec::new(),
        sessions: Vec::new(),
        staged_files: Vec::new(),
        unstaged_files: Vec::new(),
        changed_files_revision: 0,
        terminal_counter: 0,
        github_integration_enabled: false,
        single_instance_lock,
        surface_kind: crate::term_identity::SurfaceKind::Tui,
        resource_collector: Arc::default(),
        host_env: crate::term_identity::HostEnvProbe::default(),
        worker_tx,
        worker_rx,
        config_writer,
        surface: Box::new(crate::engine::NoopConfigSurface),
        reloading: false,
        command_applies: 0,
        deferred_commands: Vec::new(),
        reload_guard: None,
        reload_origin: crate::engine::ReloadOrigin::default(),
        reloaded_projects: None,
        providers: HashMap::new(),
        running_provider_pins: HashMap::new(),
        pinned_provider_configs: HashMap::new(),
        missing_provider_warnings: crate::engine::MissingProviderWarnings::default(),
        launched_drop_paste: HashMap::new(),
        companion_terminals: HashMap::new(),
        terminal_rows: crate::model::TerminalRows::default(),
        agent_tabs: HashMap::new(),
        slot_tab_positions: HashMap::new(),
        slot_tab_created_ms: HashMap::new(),
        terminating_ptys: Vec::new(),
        process_registry: crate::process_sessions::AgentProcessRegistry::default(),
        removal_workers: Vec::new(),
        pending_group_removals: Vec::new(),
        pending_folder_removals: Vec::new(),
        pending_detachments: Vec::new(),
        pending_closes: Vec::new(),
        pending_tab_restarts: Vec::new(),
        project_writes_in_flight: 0,
        unsaved_branch_drifts: std::collections::HashMap::new(),
        gh_status: GhStatus::Unknown,
        force_worker_spawn_failure: false,
        force_loop_worker_spawn_failure: AtomicBool::new(false),
        // Reloading the default config launches the host probe; point it at a
        // stand-in so no test runs the developer's own `gh`.
        gh_probe: crate::engine::GhProbeState {
            program: root.join("gh-is-not-installed").into_os_string(),
            ..Default::default()
        },
        provider_commands: crate::engine::ProviderCommandProbe::default(),
        agent_prs: std::collections::HashMap::new(),
        pr_prefs: std::collections::HashMap::new(),
        pr_prefs_retry_at: None,
        pr_unsaved: std::collections::HashSet::new(),
        branch_histories: std::collections::HashMap::new(),
        pr_revision: std::collections::HashMap::new(),
        branch_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync: Arc::new(crate::engine::PrSyncControl::default()),
        pr_poll_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pr_poll_inactive_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pr_inactive_sessions: HashSet::default(),
        pr_inactive_sweep_at: Arc::default(),
        pr_return_checks_owed: HashSet::default(),
        pr_branch_asks: HashMap::default(),
        pr_own_repos: HashMap::default(),
        checkout_repos: HashMap::default(),
        pr_branch_checks_owed: HashSet::default(),
        branch_sync_interval_secs: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        branch_sync_wait: Arc::new(crate::engine::BranchSyncWait::default()),
        pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        resume_fallback_candidates: HashMap::new(),
        resumed_tab_runs: HashSet::new(),
        tabs_wanted_running: HashSet::new(),
        conversations: crate::engine::ConversationRuntime::default(),
        real_folders,
        start_folders: super::StartFolders::default(),
        pending_deletions: HashSet::new(),
        folder_repo_statuses: HashMap::new(),
        folder_looks: crate::engine::FolderLooks::default(),
        no_branch_checked_out: std::collections::HashSet::new(),
        replaced_worktrees: std::collections::HashSet::new(),
        unread_worktrees: std::collections::HashSet::new(),
        changed_files_failures: crate::changes_status::ChangedFilesFailures::default(),
        closing_sessions: HashSet::new(),
        deletion_busy_messages: HashMap::new(),
        watched_worktree: Arc::new(Mutex::new(None::<PathBuf>)),
        changed_files_refresh: Arc::default(),
        watched_session_id: None,
        has_active_processes: Arc::new(AtomicBool::new(false)),
        serve_memory: Arc::default(),
        current_origin: crate::statusline::StatusScope::All,
        in_flight: HashSet::new(),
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
        pending_web_checkout_ops: HashMap::new(),
        pending_web_project_saves: std::collections::HashSet::new(),
        late_config_saves: crate::engine::LateConfigSaves::default(),
        pending_change_base_ops: HashMap::new(),
        pending_web_add_project_ops: HashMap::new(),
        pending_web_pr_lookup_ops: HashMap::new(),
        clones: crate::clone_project::Clones::default(),
        pending_pr_attach_ops: HashMap::new(),
        pending_pr_refreshes: HashMap::new(),
        pending_recreate_ops: HashMap::new(),
        pending_delete_ops_web: HashMap::new(),
        pending_delete_reports_web: HashMap::new(),
        pending_create_ops: HashMap::new(),
        pending_web_launch_ops: HashMap::new(),
        live_status_keys: crate::statusline::LiveStatusKeys::default(),
        last_created_op_id: None,
        declined: None,
        operations: crate::operations::Operations::default(),
        operation_in_dispatch: None,
        worker_busy_key: None,
        attachments: crate::attachments::Attachments::default(),
        dispatch_policy: None,
        deferred_operations: Vec::new(),
        deferred_policies: Vec::new(),
        created_session_by_op: HashMap::new(),
        removal_coordination: crate::engine::RemovalCoordination::default(),
    };
    // As the real start does: the process registry saved in this database, its
    // prune waited for so a test's made-up sessions are not dropped.
    if let Some(prune) = engine
        .process_registry
        .attach_store(&engine.paths.sessions_db_path)
    {
        let _ = prune.join();
    }
    engine
}

/// Run `git` in `dir`, failing the test when it does not succeed.
pub(crate) fn git(dir: &Path, args: &[&str]) {
    let out = crate::test_git::fixture_git()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository in `root` with one commit, for a test that needs git history.
pub(crate) fn repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--initial-branch=main"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("f.txt"), "hi").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    repo
}

/// One dux-made worktree `name` under project `p1`'s worktrees folder, holding
/// an agent `s-<name>` pushed onto `engine`.
pub(crate) fn agent_worktree(engine: &mut Engine, root: &Path, repo: &Path, name: &str) -> PathBuf {
    let worktree = root.join("worktrees").join("p1-name").join(name);
    crate::test_git::add_dux_worktree(repo, name, &worktree, &engine.paths.sessions_db_path, "p1");
    let mut session = sample_session(&format!("s-{name}"), "p1", name);
    if let Some(managed) = session.workspace.as_managed_mut() {
        managed.worktree_path = worktree.to_string_lossy().into_owned();
    }
    engine.sessions.push(session);
    worktree
}

/// A live `cat` provider in `cwd`, for a test that needs a running PTY.
pub(crate) fn spawn_cat(cwd: &Path) -> PtyClient {
    PtyClient::spawn_with_env("cat", &[], cwd, 24, 80, 1000, &[]).expect("spawn cat")
}

/// Send `SIGKILL` to the process `pid`, ignoring an id that names no process.
pub(crate) fn kill(pid: i32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

/// A Support-tab record (`agent_tabs` entry) owned by `session_id`.
pub(crate) fn sample_tab(id: &str, session_id: &str, provider: &str, sort_order: i64) -> AgentTab {
    AgentTab {
        id: id.to_string(),
        session_id: session_id.to_string(),
        provider: ProviderKind::new(provider),
        sort_order,
        created_at: Utc::now(),
    }
}

pub(crate) fn sample_project(id: &str, path: &str) -> Project {
    Project {
        id: id.to_string(),
        name: format!("{id}-name"),
        path: path.to_string(),
        explicit_default_provider: None,
        default_provider: ProviderKind::new("claude"),
        leading_branch: Some("main".to_string()),
        auto_reopen_agents: None,
        startup_command: None,
        env: BTreeMap::new(),
        current_branch: "main".to_string(),
        branch_status: ProjectBranchStatus::Leading,
        path_missing: false,
        created_at: None,
    }
}

pub(crate) fn sample_session(id: &str, project_id: &str, branch: &str) -> AgentSession {
    let now = Utc::now();
    AgentSession {
        id: id.to_string(),
        // Deliberately NOT the session id: the slot tab is a stored pointer at a
        // generated id, and reusing the session id would hide places assuming both.
        slot_tab_id: format!("{id}-slot"),
        provider: ProviderKind::new("claude"),
        workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
            project_id: project_id.to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: branch.to_string(),
            initial_branch: branch.to_string(),
            branch_provenance: crate::model::BranchProvenance::CreatedByDux,
            worktree_path: format!("/tmp/{id}-worktree"),
        }),
        title: Some(format!("{id}-title")),
        started_providers: Vec::new(),
        desired_running: true,
        auto_reopen_enabled: false,
        status: SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
    }
}

/// A STANDALONE agent: a folder the user already had, no project, no branch,
/// no worktree dux owns. The title is always set, as creation guarantees.
pub(crate) fn sample_standalone_session(id: &str, folder: &str) -> AgentSession {
    let now = Utc::now();
    AgentSession {
        id: id.to_string(),
        // Deliberately NOT the session id: the slot tab is a stored pointer at a
        // generated id, and reusing the session id would hide places assuming both.
        slot_tab_id: format!("{id}-slot"),
        provider: ProviderKind::new("claude"),
        workspace: crate::model::AgentWorkspace::Folder(crate::model::FolderWorkspace::chosen(
            folder.to_string(),
        )),
        title: Some(format!("{id}-title")),
        started_providers: Vec::new(),
        desired_running: true,
        auto_reopen_enabled: false,
        status: SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
    }
}

/// Pump worker events until the `gh` host probe's result has been applied: an
/// enable site launches it, and the completion arms the pull-request work.
pub(crate) fn settle_gh_probe(engine: &mut Engine) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(500))
        else {
            continue;
        };
        let is_probe = matches!(event, crate::worker::WorkerEvent::GhStatusChecked { .. });
        engine.process_worker_event(event);
        if is_probe {
            return;
        }
    }
    panic!("host probe never reported");
}

/// Take the next `ChangedFilesReady` off the worker lane, applying whatever else
/// arrives first: arming a watch also launches the directory probe.
pub(crate) fn recv_changed_files_ready(engine: &mut Engine) -> crate::worker::WorkerEvent {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(500))
        else {
            continue;
        };
        if matches!(event, crate::worker::WorkerEvent::ChangedFilesReady { .. }) {
            return event;
        }
        engine.process_worker_event(event);
    }
    panic!("the changed-files refresh never reported");
}

/// What [`delete_through_pipeline`] reports: what happened to the worktree and
/// its branches, and the record the delete vanished.
pub(crate) struct PipelineDelete {
    pub removal: crate::engine::WorktreeRemoval,
    pub finish: crate::engine::FinishDeleteSessionOutcome,
}

/// Records in `engine`'s session database that dux made the worktree of each managed agent in
/// memory, as its create would have, for a test that made the worktree with git alone.
pub(crate) fn record_agents_worktrees(engine: &Engine) {
    for session in &engine.sessions {
        if let Some(managed) = session.workspace.as_managed() {
            crate::test_git::record_dux_worktree(
                &engine.paths.sessions_db_path,
                &managed.project_id,
                Path::new(&managed.worktree_path),
                Some(&managed.branch_name),
            );
        }
    }
}

/// Delete an agent as both surfaces do, through the pipeline, driving the reaper
/// and removal worker until they report; `Ok(None)` means the agent is unknown.
#[expect(
    clippy::panic_in_result_fn,
    reason = "test helper: the Err is the refusal or removal failure under test, while a vanished agent or a removal that never reports fails the test by panicking"
)]
pub(crate) fn delete_through_pipeline(
    engine: &mut Engine,
    session_id: &str,
    worktree: crate::engine::WorktreeOnDelete,
    delete_branch: Option<bool>,
) -> anyhow::Result<Option<PipelineDelete>> {
    use crate::engine::BeginDeleteSessionOutcome;
    match engine.begin_delete_session(session_id, worktree, delete_branch) {
        BeginDeleteSessionOutcome::NotFound => Ok(None),
        BeginDeleteSessionOutcome::AlreadyInFlight => {
            anyhow::bail!("a delete of this agent is already in progress")
        }
        BeginDeleteSessionOutcome::TabLaunching => {
            anyhow::bail!("a tab of this agent is still launching")
        }
        BeginDeleteSessionOutcome::Refused { message } => anyhow::bail!("{message}"),
        BeginDeleteSessionOutcome::Checking { .. } => {
            anyhow::bail!("the delete is still looking for a mount")
        }
        BeginDeleteSessionOutcome::Inline { removal } => {
            let finish = engine
                .finish_delete_session(session_id)?
                .expect("the agent was there");
            Ok(Some(PipelineDelete { removal, finish }))
        }
        BeginDeleteSessionOutcome::AsyncStarted { .. } => {
            let finish = engine
                .finish_delete_session(session_id)?
                .expect("the agent was there");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            loop {
                for removal in engine.reap_terminating_ptys().removals {
                    let _ = engine.dispatch_deferred_worktree_removal(removal);
                }
                match engine
                    .worker_rx
                    .recv_timeout(std::time::Duration::from_millis(50))
                {
                    Ok(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                        session_id: done,
                        result,
                        kept_reason,
                    }) if done == session_id => {
                        engine.process_worker_event(
                            crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                                session_id: done,
                                result: result.clone(),
                                kept_reason,
                            },
                        );
                        return match result {
                            Ok(branches) => Ok(Some(PipelineDelete {
                                removal: crate::engine::WorktreeRemoval::Performed { branches },
                                finish,
                            })),
                            Err(message) => Err(anyhow::anyhow!(message)),
                        };
                    }
                    Ok(event) => {
                        let _ = engine.process_worker_event(event);
                    }
                    Err(_) => assert!(
                        std::time::Instant::now() < deadline,
                        "the removal never reported"
                    ),
                }
            }
        }
    }
}

/// Drive a removal's reaper and worker events until it reports; answers the
/// worker's result and fails the test when the removal never reports.
#[expect(
    clippy::panic_in_result_fn,
    reason = "test helper: the Result is the worker's answer under test, and a worker that never answers fails the test by panicking"
)]
pub(crate) fn pump_until_removed(engine: &mut Engine) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(100))
        else {
            continue;
        };
        let outcome = match &event {
            crate::worker::WorkerEvent::WorktreeRemoveCompleted { result, .. } => {
                Some(result.clone().map(|_| ()).map_err(|err| err.to_string()))
            }
            _ => None,
        };
        engine.process_worker_event(event);
        if let Some(outcome) = outcome {
            return outcome;
        }
    }
    panic!("the removal never reported");
}

/// Process worker events until the agent a create request started has launched
/// or failed. A create runs on a worker thread that makes the agent's folder, so
/// a test that returns while it runs lets the scratch directory be removed under
/// it, and the folder is made again afterwards.
pub(crate) fn settle_agent_create(engine: &mut Engine) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(100))
        else {
            continue;
        };
        let done = matches!(
            event,
            crate::worker::WorkerEvent::AgentLaunchReady(_)
                | crate::worker::WorkerEvent::AgentLaunchFailed(_)
                | crate::worker::WorkerEvent::CreateAgentFailed { .. }
        );
        engine.process_worker_event(event);
        if done {
            return;
        }
    }
    panic!("the agent create never finished");
}

/// Waits, when it drops, for an agent's startup command to end. The run writes
/// its log into the engine's directory, so a test that is still holding the
/// guard when it fails ends the run before the directory is removed. It gives up
/// after ten seconds, because a drop that panics during a panic aborts the run.
pub(crate) struct StartupRunEnded {
    registry: crate::process_sessions::AgentProcessRegistry,
    agent_id: &'static str,
}

impl StartupRunEnded {
    pub(crate) fn new(engine: &Engine, agent_id: &'static str) -> Self {
        Self {
            registry: engine.process_registry.clone(),
            agent_id,
        }
    }
}

impl Drop for StartupRunEnded {
    fn drop(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while self.registry.startup_running(self.agent_id) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// The next worker event within `timeout`, passing over the settling of
/// questions about programs in a worktree that a project leaving dux sends.
pub(crate) fn next_worker_event(
    engine: &Engine,
    timeout: std::time::Duration,
) -> Option<crate::worker::WorkerEvent> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(std::time::Instant::now())?;
        match engine.worker_rx.recv_timeout(left).ok()? {
            crate::worker::WorkerEvent::StopProgramsSettled(_) => {}
            event => return Some(event),
        }
    }
}

/// Process worker events until the look for a mount in a delete's worktrees
/// ends, and answer the reaction that carries the delete on.
pub(crate) fn finish_mount_check(engine: &mut Engine) -> crate::engine::EventReaction {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(100))
        else {
            continue;
        };
        let done = matches!(
            event,
            crate::worker::WorkerEvent::WorktreeMountsChecked { .. }
        );
        let reaction = engine.process_worker_event(event);
        if done {
            return reaction;
        }
    }
    panic!("the look for a mount never ended");
}
