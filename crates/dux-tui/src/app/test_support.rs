//! Shared test fixtures used by more than one `app` submodule's test module, so
//! render-behaviour tests build the same `App` and poll the PTY cursor as the input
//! tests. Compiled only under `#[cfg(test)]` (see the module declaration in `mod.rs`).

use crate::app::ChangesTreeState;
use crate::app::background_server::ReloadListenerChanges;
use crate::app::{
    App, CenterMode, ChangeAgentProviderMode, ChangeAgentProviderOption, ChangeAgentProviderPrompt,
    ChangeDefaultProviderOption, ChangeDefaultProviderPrompt, ChangeProjectDefaultProviderOption,
    ChangeProjectDefaultProviderPrompt, CloneProjectFocus, ConfirmFocus, ConfirmKillRunningPrompt,
    CreateAgentBranchInspection, CreateAgentRequest, DeleteAgentFocus, FocusPane,
    FullscreenOverlay, InactiveTailState, InputTarget, KillRunningAction, KillRunningFocus,
    KillRunningFooterAction, KillRunningPrompt, KillableRuntime, KillableRuntimeKind, LeftItem,
    LeftRow, LeftRowsState, MacroEditFocus, MacroEditState, MouseLayoutState, NameNewAgentFocus,
    OneShotNotes, OverlayCheckbox, OverlayCheckboxId, OverlayMouseLayout, OverlayMouseLayoutState,
    PaneFlags, ProjectChooserIntent, PromptState, RawPaste, RedrawGate, RightSection,
    RuntimeTargetId, SearchableList, ServingFlags, StartupCommandLogFocus, StartupCommandLogPrompt,
    TermGridPos, TerminalSelection, TextInput, ViewPrefs, WelcomeLogo, WorkerEvent,
};
use crate::clipboard::Clipboard;
use crate::config::{DuxPaths, ProjectConfig};
use crate::keybindings::{Action, BINDING_DEFS, RuntimeBindings};
use crate::model::{
    AgentSession, Project, ProjectBranchStatus, ProviderKind, SessionStatus, SessionSurface,
};
use crate::numeric::usize_to_u16_wrapping;
use crate::pty::PtyClient;
use crate::statusline::KeyedStatusController;
use crate::statusline::LiveStatusKeys;
use crate::statusline::StatusScope;
use crate::storage::SessionStore;
use crate::theme::Theme;
use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use dux_core::attachments::Attachments;
use dux_core::changes_status::ChangedFilesFailures;
use dux_core::clone_project::Clones;
use dux_core::engine::BranchSyncWait;
use dux_core::engine::GhProbeState;
use dux_core::engine::PrSyncControl;
use dux_core::engine::ReloadOrigin;
use dux_core::engine::RemovalCoordination;
use dux_core::ids::TabId;
use dux_core::operations::Operations;
use dux_core::process_sessions::AgentProcessRegistry;
use dux_core::worker::BrowserEntry;
use dux_core::worker::ResolvedPullRequest;
use dux_core::worker::ReviewCopyConsent;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::text::Line;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use tempfile::tempdir;

/// Whether a worktree a test builds has uncommitted changes, or was never
/// checked: the manager's own three answers.
pub(crate) use dux_core::worktree_manager::DirtyState as WorktreeState;

pub(crate) fn default_bindings() -> RuntimeBindings {
    RuntimeBindings::new(|action| {
        BINDING_DEFS
            .iter()
            .find(|d| d.action == action)
            .map_or_default(|d| d.default_keys.to_vec())
    })
}

pub(crate) fn run_git(cwd: &std::path::Path, args: &[&str]) {
    run_git_output(cwd, args);
}

pub(crate) fn run_git_output(cwd: &std::path::Path, args: &[&str]) -> String {
    let output = dux_core::test_git::fixture_git()
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

enum TemplateEntry {
    Dir(PathBuf),
    File {
        rel: PathBuf,
        bytes: Vec<u8>,
        mode: u32,
    },
    Symlink {
        rel: PathBuf,
        target: PathBuf,
    },
}

fn init_test_repo_with_git(path: &Path) {
    run_git(path, &["init", "-b", "main"]);
    run_git(path, &["config", "user.name", "test"]);
    run_git(path, &["config", "user.email", "t@t"]);
    run_git(path, &["commit", "--allow-empty", "-m", "init"]);
}

fn collect_template_entries(root: &Path, dir: &Path, out: &mut Vec<TemplateEntry>) {
    let mut children: Vec<_> = std::fs::read_dir(dir)
        .expect("read template .git dir")
        .map(|entry| entry.expect("read template .git entry"))
        .collect();
    children.sort_by_key(std::fs::DirEntry::file_name);
    for child in children {
        let full = child.path();
        let rel = full
            .strip_prefix(root)
            .expect("entry lives under template .git")
            .to_path_buf();
        let meta = std::fs::symlink_metadata(&full).expect("stat template .git entry");
        let kind = meta.file_type();
        if kind.is_dir() {
            out.push(TemplateEntry::Dir(rel));
            collect_template_entries(root, &full, out);
        } else if kind.is_symlink() {
            let target = std::fs::read_link(&full).expect("read template .git symlink");
            out.push(TemplateEntry::Symlink { rel, target });
        } else {
            let bytes = std::fs::read(&full).expect("read template .git file");
            let mode = meta.permissions().mode() & 0o7777;
            out.push(TemplateEntry::File { rel, bytes, mode });
        }
    }
}

fn cached_test_repo_template() -> &'static [TemplateEntry] {
    static TEMPLATE: OnceLock<Vec<TemplateEntry>> = OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let tmp = tempdir().expect("create template repo tempdir");
        init_test_repo_with_git(tmp.path());
        let git_dir = tmp.path().join(".git");
        let mut entries = vec![TemplateEntry::Dir(PathBuf::new())];
        collect_template_entries(&git_dir, &git_dir, &mut entries);
        entries
    })
}

// Materialize one process-cached `.git` snapshot instead of spawning four git
// processes per test; each caller gets an independent private repository.
pub(crate) fn init_test_repo(path: &Path) {
    let git_dir = path.join(".git");
    assert!(
        !git_dir.exists(),
        "init_test_repo expects a directory without an existing .git: {}",
        path.display()
    );
    for entry in cached_test_repo_template() {
        match entry {
            TemplateEntry::Dir(rel) => {
                std::fs::create_dir(git_dir.join(rel)).expect("create template .git dir");
            }
            TemplateEntry::File { rel, bytes, mode } => {
                let dest = git_dir.join(rel);
                std::fs::write(&dest, bytes).expect("write template .git file");
                std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(*mode))
                    .expect("set template .git file mode");
            }
            TemplateEntry::Symlink { rel, target } => {
                std::os::unix::fs::symlink(target, git_dir.join(rel))
                    .expect("create template .git symlink");
            }
        }
    }
}

/// Make `path` a repository's top level with `branch` checked out, as a managed
/// agent's working copy is. git refuses to read or write in a folder that is not
/// a top level, so a background read of the agent would otherwise end in an
/// error that takes the status line whenever it lands.
fn init_agent_working_copy(path: &Path, branch: &str) {
    init_test_repo(path);
    let git_dir = path.join(".git");
    std::fs::rename(
        git_dir.join("refs/heads/main"),
        git_dir.join("refs/heads").join(branch),
    )
    .expect("the template repository keeps its branch as a loose ref");
    std::fs::write(git_dir.join("HEAD"), format!("ref: refs/heads/{branch}\n"))
        .expect("point HEAD at the agent's branch");
}

#[expect(
    clippy::too_many_lines,
    reason = "one field initializer per App field, the test twin of the production constructor"
)]
pub(crate) fn test_app(bindings: RuntimeBindings) -> App {
    let tmp = tempdir().expect("tempdir");
    let root = tmp.path().to_path_buf();
    init_test_repo(&root);

    let paths = DuxPaths {
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
        root: root.clone(),
    };
    std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees dir");
    init_agent_working_copy(&paths.worktrees_root, "agent-branch");
    let session_store = SessionStore::open(&paths.sessions_db_path).expect("session store");
    let now = Utc::now();
    let project = Project {
        id: "project-1".to_string(),
        name: "demo".to_string(),
        path: root.to_string_lossy().to_string(),
        explicit_default_provider: None,
        default_provider: ProviderKind::from_str("codex"),
        leading_branch: Some("main".to_string()),
        auto_reopen_agents: None,
        startup_command: None,
        env: BTreeMap::default(),
        current_branch: "main".to_string(),
        branch_status: ProjectBranchStatus::Unknown,
        path_missing: false,
        created_at: None,
    };
    session_store
        .upsert_project(&ProjectConfig {
            id: project.id.clone(),
            path: project.path.clone(),
            name: Some(project.name.clone()),
            default_provider: None,
            leading_branch: project.leading_branch.clone(),
            auto_reopen_agents: project.auto_reopen_agents,
            startup_command: project.startup_command.clone(),
            env: project.env.clone(),
        })
        .expect("seed project");
    let session = AgentSession {
        id: "session-1".to_string(),
        slot_tab_id: "session-1-slot".to_string(),
        provider: ProviderKind::from_str("codex"),
        title: None,
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: true,
        status: SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: project.id.clone(),
            project_path: Some(project.path.clone()),
            source_branch: "main".to_string(),
            branch_name: "agent-branch".to_string(),
            initial_branch: "agent-branch".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: paths.worktrees_root.to_string_lossy().to_string(),
        }),
    };
    let (worker_tx, worker_rx) = mpsc::channel();
    let single_instance_lock = crate::lockfile::SingleInstanceLock::acquire(&paths.lock_path)
        .expect("single-instance lock for test App");
    let config_writer = dux_core::config_queue::ConfigWriteQueue::with_status_lane(
        paths.config_path.clone(),
        worker_tx.clone(),
        &dux_core::config::Config::default(),
    );
    let engine = dux_core::engine::Engine {
        config: dux_core::test_provider::harmless_config(),
        paths,
        session_store,
        projects: vec![project],
        sessions: vec![session],
        staged_files: Vec::new(),
        unstaged_files: Vec::new(),
        changed_files_revision: 0,
        terminal_counter: 0,
        github_integration_enabled: false,
        single_instance_lock,
        surface_kind: dux_core::term_identity::SurfaceKind::Tui,
        resource_collector: Arc::default(),
        host_env: dux_core::term_identity::HostEnvProbe::default(),
        worker_tx,
        worker_rx,
        config_writer,
        surface: Box::new(crate::TuiConfigSurface),
        reloading: false,
        command_applies: 0,
        deferred_commands: Vec::new(),
        reload_guard: None,
        reload_origin: ReloadOrigin::default(),
        reloaded_projects: None,
        providers: std::collections::HashMap::new(),
        running_provider_pins: std::collections::HashMap::new(),
        pinned_provider_configs: std::collections::HashMap::new(),
        missing_provider_warnings: dux_core::engine::MissingProviderWarnings::default(),
        launched_drop_paste: HashMap::default(),
        companion_terminals: std::collections::HashMap::new(),
        terminal_rows: dux_core::model::TerminalRows::default(),
        agent_tabs: std::collections::HashMap::new(),
        slot_tab_positions: std::collections::HashMap::new(),
        slot_tab_created_ms: std::collections::HashMap::new(),
        terminating_ptys: Vec::new(),
        process_registry: AgentProcessRegistry::default(),
        removal_workers: Vec::new(),
        pending_group_removals: Vec::new(),
        pending_folder_removals: Vec::new(),
        pending_detachments: Vec::new(),
        pending_closes: Vec::new(),
        pending_tab_restarts: Vec::new(),
        project_writes_in_flight: 0,
        unsaved_branch_drifts: std::collections::HashMap::new(),
        gh_status: crate::model::GhStatus::Unknown,
        gh_probe: GhProbeState::default(),
        provider_commands: dux_core::engine::ProviderCommandProbe::default(),
        agent_prs: std::collections::HashMap::new(),
        pr_prefs: std::collections::HashMap::new(),
        pr_prefs_retry_at: None,
        pr_unsaved: std::collections::HashSet::new(),
        branch_histories: std::collections::HashMap::new(),
        pr_revision: std::collections::HashMap::new(),
        branch_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync_sessions: Arc::new(Mutex::new(Vec::new())),
        pr_sync: Arc::new(PrSyncControl::default()),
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
        branch_sync_wait: Arc::new(BranchSyncWait::default()),
        pr_backoff: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        resume_fallback_candidates: std::collections::HashMap::new(),
        resumed_tab_runs: std::collections::HashSet::new(),
        tabs_wanted_running: std::collections::HashSet::new(),
        conversations: dux_core::engine::ConversationRuntime::default(),
        real_folders: dux_core::engine::RealFolders::default(),
        start_folders: dux_core::engine::StartFolders::default(),
        pending_deletions: std::collections::HashSet::new(),
        folder_repo_statuses: std::collections::HashMap::new(),
        folder_looks: dux_core::engine::FolderLooks::default(),
        no_branch_checked_out: std::collections::HashSet::new(),
        replaced_worktrees: std::collections::HashSet::new(),
        unread_worktrees: std::collections::HashSet::new(),
        changed_files_failures: ChangedFilesFailures::default(),
        closing_sessions: std::collections::HashSet::new(),
        deletion_busy_messages: std::collections::HashMap::new(),
        watched_worktree: Arc::new(Mutex::new(None::<PathBuf>)),
        changed_files_refresh: Arc::default(),
        watched_session_id: None,
        current_origin: StatusScope::default(),
        has_active_processes: Arc::new(AtomicBool::new(false)),
        serve_memory: Arc::default(),
        in_flight: std::collections::HashSet::new(),
        rename_expected: std::collections::HashMap::new(),
        pr_last_checked: std::collections::HashMap::new(),
        changed_files_poller_started: AtomicBool::new(false),
        branch_sync_worker_started: AtomicBool::new(false),
        pty_activity: std::collections::HashMap::new(),
        terminal_activity_at: std::collections::HashMap::new(),
        pty_input: std::collections::HashMap::new(),
        pty_pointer: std::collections::HashMap::new(),
        pty_used: std::collections::HashSet::new(),
        needs_attention: std::collections::HashSet::new(),
        reported_tabs: std::collections::HashMap::new(),
        failed_tab_runs: std::collections::HashMap::new(),
        pty_progress: std::collections::HashMap::new(),
        agent_viewed: std::collections::HashMap::new(),
        last_foreground_refresh: None,
        pending_web_checkout_ops: std::collections::HashMap::new(),
        pending_web_project_saves: std::collections::HashSet::new(),
        late_config_saves: dux_core::engine::LateConfigSaves::default(),
        pending_change_base_ops: std::collections::HashMap::new(),
        pending_web_add_project_ops: std::collections::HashMap::new(),
        pending_web_pr_lookup_ops: std::collections::HashMap::new(),
        clones: Clones::default(),
        pending_pr_attach_ops: std::collections::HashMap::new(),
        pending_pr_refreshes: std::collections::HashMap::new(),
        pending_recreate_ops: std::collections::HashMap::new(),
        pending_delete_ops_web: std::collections::HashMap::new(),
        pending_delete_reports_web: std::collections::HashMap::new(),
        pending_create_ops: std::collections::HashMap::new(),
        pending_web_launch_ops: std::collections::HashMap::new(),
        live_status_keys: LiveStatusKeys::default(),
        last_created_op_id: None,
        declined: None,
        operations: Operations::default(),
        operation_in_dispatch: None,
        worker_busy_key: None,
        attachments: Attachments::default(),
        dispatch_policy: None,
        deferred_operations: Vec::new(),
        deferred_policies: Vec::new(),
        created_session_by_op: std::collections::HashMap::new(),
        removal_coordination: RemovalCoordination::default(),
    };
    let app_live_status_keys = engine.live_status_keys.clone();
    let scratch = dux_core::test_scratch::ScratchDir::from(tmp);
    let mut app = App {
        engine,
        bindings,
        selected_left: 0,
        left_terminals: Vec::new(),
        left_terminal_rows: HashMap::new(),
        terminal_row_shown: HashMap::new(),
        dock_layouts: std::collections::HashMap::new(),
        dock_active: std::collections::HashMap::new(),
        stopped_layout: None,
        last_dock_strip: None,
        right_section: RightSection::Unstaged,
        files_index: 0,
        unstaged_window_start: 0,
        staged_window_start: 0,
        files_search: TextInput::new(),
        files_search_active: false,
        commit_input: TextInput::new()
            .with_multiline(4)
            .with_placeholder("Type your commit message\u{2026}"),
        pending_commit: None,
        left_width_pct: 20,
        right_width_pct: 23,
        terminal_dock_pct: 35,
        staged_pane_height_pct: 50,
        commit_pane_height_pct: 40,
        focus: FocusPane::Left,
        center_mode: CenterMode::Agent,
        resize_mode: false,
        help_scroll: None,
        last_help_height: 0,
        last_help_lines: 0,
        last_first_load_height: 0,
        last_first_load_lines: 0,
        last_error_dialog_height: 0,
        last_error_dialog_lines: 0,
        pending_first_load: None,
        unpushed_count_rx: None,
        folder_files_rx: None,
        project_worktree_files: None,
        project_delete_worktrees: None,
        project_delete_worktrees_rx: None,
        project_delete_asked: None,
        project_delete_failed: None,
        rename_pushed_rx: None,
        pr_clone_check_rx: None,
        uncommitted_files_rx: None,
        ui_jobs: crate::app::ui_jobs::UiJobs::default(),
        path_completion: crate::app::PathCompletion::default(),
        browser_add: crate::app::BrowserAdd::default(),
        theme_previews: None,
        diff_wrap_ask: None,
        pr_clone_awaiting: None,
        notes_fetch_rx: None,
        notes_fetch_key: None,
        // Nothing listens on port 1, so a fetch a test starts fails at once
        // instead of asking GitHub.
        release_notes_api_base: "http://127.0.0.1:1",
        deferred_first_load_notes: None,
        notes_fetch_explicit_request: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            false,
        )),
        fullscreen_overlay: FullscreenOverlay::None,
        startup_log_viewer: None,
        server_log_viewer: None,
        // The production default from `ui.status_clear_seconds`, deliberately
        // NOT zero: zero switches the status line out of its queue and into
        // most-recent-wins, so a test app built that way exercises a path almost
        // no user runs and would let a queueing bug through untouched.
        status: KeyedStatusController::with_clear_after(std::time::Duration::from_secs(u64::from(
            dux_core::config::Config::default().ui.status_clear_seconds,
        )))
        .with_live_keys(app_live_status_keys),
        missing_project_warning_gen: None,
        palette_hint_gen: None,
        palette_opened_over: super::PaletteOpenedOver::NotRecorded,
        prompt: PromptState::None,
        heard_stop_programs_settles: std::collections::HashMap::new(),
        input_target: InputTarget::None,
        session_surface: crate::model::SessionSurface::Agent,
        clipboard: Clipboard::new(),
        active_terminal_id: None,
        focused_tabs: std::collections::HashMap::new(),
        host_forward_carry: Vec::new(),
        extended_keys: crate::keybindings::ExtendedKeys::Off,
        host_keys: crate::host_keys::HostKeysState::default(),
        host_forward_error_logged_at: None,
        agent_tab_regions: Vec::new(),
        pty_sizes: std::collections::HashMap::new(),
        part_targets: crate::app::PartTargets::default(),
        tui_launched_ptys: HashSet::default(),
        pull_request_create: None,
        standalone_create: None,
        standalone_refused: Vec::new(),
        clone_draft: None,
        macro_editor_version: None,
        pending_pty_takeover: None,
        row_card_memo: crate::app::row_card::RowCardMemo::default(),
        held_row_view: None,
        last_refused_pty_resize: None,
        scroll_mode: std::collections::HashSet::new(),
        last_diff_height: 0,
        last_diff_visual_lines: 0,
        diff_rows: None,
        theme: Theme::default_dark(),
        tick_count: 0,
        start_time: std::time::Instant::now(),
        refusal_blink: None,
        inactive_search_dismissed: None,
        left_items_cache: Vec::new(),
        left_search_order: crate::app::ListSearchOrder::Usual,
        mouse_layout: MouseLayoutState::default(),
        overlay_layout: OverlayMouseLayoutState::default(),
        mouse_drag: None,
        dock_drag_began_pct: 0,
        row_drag: None,
        tab_drag: None,
        last_tab_strip: None,
        center_mouse_forward: None,
        last_mouse_click: None,
        pressed_button: None,
        takeover_press: None,
        dormant_tab_press: None,
        dormant_card_focus: crate::app::dormant_card::DormantCardFocus::default(),
        interactive_patterns: crate::keybindings::InteractiveBytePatterns {
            bindings: Vec::new(),
        },
        raw_input_parser: crate::raw_input::RawInputParser::default(),
        terminal_input: crate::terminal_input::TerminalInput::default(),
        terminal_reading: crate::app::TerminalReading::Reading,
        debug_raw_input: super::debug_input::DebugRawInput::default(),
        raw_input_buf: Vec::new(),
        forwarding_reader_pty: None,
        raw_input_read_while_loading: false,
        last_input_reader: crate::app::RunInputReader::Structured,
        paste_remainder: None,
        keys_went_to: None,
        terminal_focus: crate::focus::TerminalFocus::new(),
        macro_bar: None,
        sigwinch_flag: Arc::new(AtomicBool::new(false)),
        sigwinch_sig_id: None,
        resize_wake: None,
        shutdown_flag: Arc::new(AtomicBool::new(false)),
        shutdown_sig_ids: Vec::new(),
        redraw: RedrawGate::default(),
        welcome_tip_index: 0,
        welcome_tip_selection: usize::MAX,
        syntax_cache: std::sync::Arc::new(crate::diff::SyntaxCache::new()),
        pending_diff: None,
        changes_tree: ChangesTreeState::default(),
        diff_request_seq: 0,
        part_snapshots: crate::app::PartSnapshots::default(),
        terminal_selection: None,
        pending_link_click: None,
        pending_pr_banner_press: None,
        pr_cursors: std::collections::HashMap::new(),
        last_link_open: None,
        url_opener: crate::app::default_url_opener(),
        startup_log_selection: None,
        startup_log_selection_base: 0,
        pending_server_flip: None,
        drawn_ptys: Vec::new(),
        published_ptys: None,
        companion: None,
        left_rows: Vec::new(),
        tui_fallback_tabs: HashSet::default(),
        pending_background_server_start: None,
        pending_tailscale_mode_op: None,
        tailscale_answer_from: crate::app::TailscaleAnswerFrom::Serve,
        reload_listener_changes: ReloadListenerChanges::default(),
        pending_persist_ops: std::collections::HashMap::new(),
        pending_worktree_ops: std::collections::HashMap::new(),
        pending_pr_lookup_ops: std::collections::HashMap::new(),
        pending_pr_lookup_op: crate::app::PrLookupWait::Nothing,
        pending_pr_reference: None,
        pending_pr_reference_op: None,
        dispatched_pr_lookups: Vec::new(),
        pending_delete_ops: std::collections::HashMap::new(),
        pending_reconnect_ops: std::collections::HashMap::new(),
        pending_checkout_inspect_ops: std::collections::HashMap::new(),
        pending_changed_files_refresh: None,
        pending_server_flip_op: None,
        pending_config_reload_op: None,
        project_list_reload: crate::app::ProjectListReload::NotAsked,
        pending_branch_listing: None,
        agent_filter: None,
        test_scratch_dirs: scratch.into(),
        panes: PaneFlags {
            left_collapsed: false,
            right_collapsed: false,
            right_hidden: false,
        },
        inactive_tail: InactiveTailState {
            collapsed: false,
            overridden: false,
        },
        raw_paste: RawPaste {
            in_bracket: false,
            normalize: false,
            newlines: crate::raw_input::PasteNewlines::default(),
            program_in_paste: false,
        },
        welcome_logo: WelcomeLogo {
            visible: false,
            alt: false,
        },
        view_prefs: ViewPrefs {
            show_diff_line_numbers: false,
            pr_banner_at_bottom: true,
        },
        serving: ServingFlags {
            flip_preflight_pending: false,
            background_preflight_pending: false,
            background_wanted: false,
        },
        left_list: LeftRowsState {
            built: false,
            cursor_parked: false,
            top: 0,
            last_top: 0,
            wheel_left_cursor_at: None,
        },
        notes: OneShotNotes {
            force_redraw: false,
            companion_followup_ran: false,
            create_agent_started_here: false,
        },
    };
    app.interactive_patterns = app.bindings.interactive_byte_patterns();
    app.rebuild_left_items();
    app.selected_left = 1;
    app
}

impl App {
    /// Record `size` as the geometry last sent to the focused part's pty, as a
    /// render would, which is what a page of scrolling is measured against.
    pub(crate) fn set_focused_pty_size(&mut self, size: (u16, u16)) {
        if let Some(id) = self.selected_terminal_surface_id() {
            self.pty_sizes.insert(id, size);
        }
    }
}

/// A browser tab at 10.0.0.7 watching `pty_id`, a terminal of `agent`, as
/// the attachment registry records one.
pub(crate) fn watch_from_a_browser(app: &App, pty_id: &str, agent: &str) -> u64 {
    use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};
    app.engine.attachments.register(
        "browser-tab",
        ConnectionFacts {
            surface: Surface::Browser,
            device: Some("Firefox".to_string()),
            address: Some("10.0.0.7".parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        },
        None,
    );
    app.engine
        .attachments
        .attach(
            "browser-tab",
            Target {
                kind: TargetKind::Tab,
                id: pty_id.to_string(),
                agent: Some(agent.to_string()),
            },
            None,
            None,
        )
        .unwrap()
}

/// The browser tab [`watch_from_a_browser`] would open, having driven the
/// row and lost its connection while it was looking at `pty_id`: in the way of
/// a change to the row for the presence grace, with no socket open and nobody
/// driving the row. A browser that only has a row open sits under the
/// take-over card and is in nobody's way.
pub(crate) fn lost_while_looking_from_a_browser(app: &App, pty_id: &str, agent: &str) {
    use dux_core::attachments::{ConnectionFacts, Surface, Target, TargetKind};
    app.engine.attachments.register(
        "browser-tab",
        ConnectionFacts {
            surface: Surface::Browser,
            device: Some("Firefox".to_string()),
            address: Some("10.0.0.7".parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        },
        None,
    );
    lose_a_driver(
        app,
        "browser-tab",
        Target {
            kind: TargetKind::Tab,
            id: pty_id.to_string(),
            agent: Some(agent.to_string()),
        },
    );
}

/// `connection` drove `target`'s row and lost its connection while it was
/// looking at `target`, so it stays in the way for the presence grace.
pub(crate) fn lose_a_driver(app: &App, connection: &str, target: dux_core::attachments::Target) {
    app.engine.attachments.lose_a_driver(
        connection,
        target,
        std::time::Instant::now(),
        std::time::Duration::from_secs(300),
    );
}

pub(crate) fn sign_out_the_browser(app: &App) {
    app.engine
        .attachments
        .deregister("browser-tab", dux_core::attachments::Ending::Deliberate);
}

pub(crate) fn stop_watching(app: &App, token: u64) {
    app.engine.attachments.detach(
        token,
        dux_core::attachments::Ending::Deliberate,
        std::time::Instant::now(),
        std::time::Duration::ZERO,
    );
}

/// Whether the selected terminal surface has raised its has-output flag, the
/// one the renderer checks before it draws the grid rather than the loading
/// card. A frame drawn while it is down leaves the snapshot the test then
/// inspects unrefreshed, so a wait on the child's text, cursor or history
/// that a render follows waits on this too, rather than relying on the
/// reader to have raised it in the same step it parsed that output.
pub(crate) fn surface_has_output(app: &App) -> bool {
    app.selected_terminal_surface_client()
        .is_some_and(dux_core::pty::PtyClient::has_output)
}

/// Block until the selected terminal surface has parsed `marker` into its
/// visible grid and is ready to be drawn (see [`surface_has_output`]). Pass the
/// LAST thing the child prints, so a test that scrolls or measures afterwards
/// is not racing output that is still arriving. Panics if that has not
/// happened within 10s.
pub(crate) fn wait_for_parsed_output(app: &mut App, marker: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        app.refresh_snapshot_buf();
        let screen: String = app
            .part_snapshots
            .main
            .buf
            .cells
            .iter()
            .map(|cell| cell.symbol.as_str())
            .collect();
        if screen.contains(marker) && surface_has_output(app) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "test setup: the child's output {marker:?} was not parsed and drawable within 10s"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Put the selected terminal surface into SCROLL MODE the way a user does:
/// wait until the child has actually produced scrollback history, scroll up by
/// `lines`, and record the gesture through the same entry point the scroll keys
/// and the wheel use. Polls instead of sleeping a fixed amount, so the test is
/// waiting on the fact it depends on (real history) rather than on a guess.
/// Also waits until the surface is drawable (see [`surface_has_output`]).
/// Panics if no history appears within ~2s.
pub(crate) fn enter_scroll_mode(app: &mut App, lines: usize) {
    for _ in 0..200 {
        if !surface_has_output(app) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            continue;
        }
        if let Some(provider) = app.selected_terminal_surface_client() {
            provider.scroll(dux_core::pty::ScrollDirection::Up, lines);
            if provider.scrollback_offset() > 0 {
                app.note_user_scroll();
                assert!(
                    app.scroll_mode_active(),
                    "a user scroll above the live edge must enter scroll mode"
                );
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("PTY produced no scrollback to scroll into within 2s");
}

/// Deterministically wait until the PTY child for the active terminal surface
/// has parked its cursor at the given (row, col), polling the live snapshot
/// instead of guessing a fixed sleep. The caller must have set up the surface
/// so `refresh_snapshot_buf` resolves a provider: either `session_surface ==
/// Agent` with the session's provider in `app.engine.providers`, or
/// `session_surface == Terminal` with `active_terminal_id` pointing at an
/// `app.engine.companion_terminals` entry. Also waits until the surface is
/// drawable (see [`surface_has_output`]). Panics with the observed cursor if
/// the child does not reach the expected position within ~2s.
pub(crate) fn wait_for_agent_cursor(app: &mut App, row: u16, col: u16) {
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        if matches!(app.part_snapshots.get(app.focused_part()).buf.cursor, Some(c) if c.row == row && c.col == col)
            && surface_has_output(app)
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "PTY did not park its cursor at row {row}, col {col} within 2s (got {:?})",
        app.part_snapshots.get(app.focused_part()).buf.cursor
    );
}

/// Block until the PTY client keyed by `key` is in the exact state the exit
/// prune requires, END OF INPUT plus a REAPED EXIT STATUS, then return so the
/// caller can `drain_events()` exactly ONCE and assert the prune happened.
///
/// Both arms are load-bearing, and waiting on either alone has raced in the
/// past. They are different facts arriving from different places: `is_exited` is
/// set by the reader thread when the read side EOFs, while `try_wait` reaps the
/// child and stamps the reap instant. The prune policy is
/// `dux_core::engine::agent_pty_ready_to_prune(exit_status_known, since_eof,
/// since_reap)`, which REFUSES to prune until it holds both, until
/// `REAPED_DRAIN_GRACE` (250ms) expires on either clock. Each fact is read
/// exactly once and cannot be recovered afterwards, so pruning early loses one:
/// without the drain the crash excerpt comes off a half-filled buffer, and
/// without the status `exit_success` is `None`, which stops a clean exit from
/// closing its tab row. Break on `is_exited` alone and the test lands inside the
/// window where the reader has `EOFed` but the child is not yet waitable (the
/// kernel closes a dying task's descriptors before it makes the task waitable),
/// one drain sees nothing, and the prune assertion fires: that is the roughly
/// 1-in-40 flake this helper exists to remove.
///
/// `try_wait` is memoized on `PtyClient`, so polling it here does not steal the
/// status from the prune that follows.
///
/// A single drain, rather than a retry loop, is also deliberate: with both facts
/// in hand the prune MUST fire. That is a product guarantee, and a loop would
/// stop pinning it.
pub(crate) fn wait_for_pty_eof(app: &mut App, key: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !app
        .engine
        .providers
        .get_mut(dux_core::ids::TabIdRef::new(key))
        .is_some_and(|c| c.is_exited() && c.try_wait().is_some())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "PTY {key} never reached end of input with a reaped exit status"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Build the three provider pickers in a state a user can really reach:
/// two options, the FIRST one already active (so it is the no-op row) and
/// the second one a real change.
pub(crate) fn agent_provider_prompt() -> ChangeAgentProviderPrompt {
    ChangeAgentProviderPrompt {
        session_id: "s1".to_string(),
        tab_id: "s1".to_string(),
        session_label: "agent".to_string(),
        worktree_path: "/tmp/wt".to_string(),
        options: vec![
            ChangeAgentProviderOption {
                provider: ProviderKind::new("claude"),
                supports_resume: true,
                resume_available: false,
                is_current: true,
            },
            ChangeAgentProviderOption {
                provider: ProviderKind::new("codex"),
                supports_resume: true,
                resume_available: false,
                is_current: false,
            },
        ],
        selected: 0,
        mode: ChangeAgentProviderMode::Retarget,
    }
}

pub(crate) fn default_provider_prompt() -> ChangeDefaultProviderPrompt {
    ChangeDefaultProviderPrompt {
        current: ProviderKind::new("claude"),
        options: vec![
            ChangeDefaultProviderOption {
                provider: ProviderKind::new("claude"),
                is_current: true,
            },
            ChangeDefaultProviderOption {
                provider: ProviderKind::new("codex"),
                is_current: false,
            },
        ],
        selected: 0,
    }
}

pub(crate) fn project_default_provider_prompt(
    project_id: String,
    project_name: String,
) -> ChangeProjectDefaultProviderPrompt {
    ChangeProjectDefaultProviderPrompt {
        return_to: None,
        project_id,
        project_name,
        current: ProviderKind::new("claude"),
        global_default: ProviderKind::new("claude"),
        inherits_global_default: true,
        options: vec![
            ChangeProjectDefaultProviderOption {
                provider: None,
                is_current: true,
            },
            ChangeProjectDefaultProviderOption {
                provider: Some(ProviderKind::new("codex")),
                is_current: false,
            },
        ],
        selected: 0,
    }
}

/// A test app's scratch root must go when the app does. Every test in this
/// crate builds one, so a helper that keeps the directory past the app fills the
/// temp directory one repository at a time (a RAM-backed `/tmp` runs out of
/// inodes long before it runs out of bytes).
#[test]
fn test_app_removes_its_scratch_root_when_dropped() {
    let app = test_app(default_bindings());
    let root = app.engine.paths.root.clone();
    assert!(root.join(".git").exists(), "the fixture repository exists");
    drop(app);
    assert!(
        !root.exists(),
        "the scratch root {} outlived the app",
        root.display()
    );
}

/// Selecting, reloading the config and much else start a read of the selected
/// agent's changed files, and a failed read takes the status line whenever its
/// answer lands, so a test that reads the line would pass or fail on timing.
#[test]
fn a_changed_files_read_of_the_test_apps_agent_succeeds() {
    let mut app = test_app(default_bindings());
    app.reload_changed_files();
    assert!(
        app.pending_changed_files_refresh.is_some(),
        "the read under test started"
    );

    drain_until(&mut app, "the read's answer", |app| {
        app.pending_changed_files_refresh.is_none()
    });

    assert_ne!(
        app.status.tone(),
        crate::statusline::StatusTone::Error,
        "{}",
        app.status.text()
    );
}

/// Every test in this crate builds its engine here, so a stock provider table
/// in the fixture would let any launching test exec the developer's real agent
/// CLI.
#[test]
fn test_app_cannot_launch_a_real_agent_cli() {
    let app = test_app(default_bindings());
    dux_core::test_provider::assert_fixture_config_is_harmless(&app.engine.config);
}

/// Spawn a shell that echoes what it is given for half a second and install it
/// as the fixture agent's slot provider.
pub(crate) fn install_cat_pty(app: &mut App) {
    install_cat_pty_at(app, "session-1-slot");
}

/// [`install_cat_pty`] for the tab `tab_id`.
pub(crate) fn install_cat_pty_at(app: &mut App, tab_id: &str) {
    let client = crate::pty::PtyClient::spawn(
        "sh",
        &["-c".to_string(), "cat; sleep 0.5".to_string()],
        std::path::Path::new("."),
        10,
        10,
        100,
    )
    .expect("spawn pty");
    app.engine
        .providers
        .insert(dux_core::ids::TabId::new(tab_id), client);
}

/// The tab `tab_id` runs a program that reported a failed turn, `failure` saying
/// whether anybody has looked at the tab since.
pub(crate) fn report_a_failed_turn(
    app: &mut App,
    tab_id: &str,
    failure: dux_core::engine::tab_status::TurnFailure,
) {
    install_cat_pty_at(app, tab_id);
    app.engine.reported_tabs.insert(
        dux_core::ids::TabId::new(tab_id),
        dux_core::engine::tab_status::ReportedTab::failed_turn(failure),
    );
}

/// A changed file as the changes lists record it: `path` under `status`, with
/// `additions` and `deletions` counted, and none of the binary, diff-excluded,
/// rename or folder flags set.
pub(crate) fn changed_file(
    path: &str,
    status: &str,
    additions: usize,
    deletions: usize,
) -> dux_core::model::ChangedFile {
    dux_core::model::ChangedFile {
        path: path.to_string(),
        status: status.to_string(),
        additions,
        deletions,
        binary: false,
        diff_excluded: false,
        renamed_from: None,
        kind: dux_core::model::ChangedFileKind::File,
        non_utf8_name: false,
    }
}

/// Draw the whole app once at `width` by `height` and return the painted cells.
pub(crate) fn render_at(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("terminal");
    terminal.draw(|frame| app.render(frame)).expect("render");
    terminal.backend().buffer().clone()
}

/// Every row of `buf` read back as text, top to bottom, joined by newlines.
pub(crate) fn screen(buf: &ratatui::buffer::Buffer) -> String {
    let width = usize::from(buf.area.width);
    buf.content()
        .iter()
        .map(|c| c.symbol().to_string())
        .collect::<Vec<_>>()
        .chunks(width)
        .map(<[std::string::String]>::concat)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn finish_ui_jobs(app: &mut App) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !app.ui_jobs.is_idle() {
        assert!(
            std::time::Instant::now() < deadline,
            "a worker job never answered; status: {}",
            app.status.text()
        );
        app.drain_ui_jobs();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Opening a worktree "in an editor" from this crate's tests resolves to the
/// stand-in and opens nothing, and a real editor command is refused rather
/// than launched on the developer's desktop.
#[test]
fn test_app_opens_worktrees_only_in_the_stand_in_editor() {
    let mut app = test_app(default_bindings());
    let worktree = tempfile::tempdir().unwrap();
    let path = worktree.path().to_string_lossy().into_owned();
    let editors = crate::editor::detect_installed_editors();
    let editor = crate::editor::preferred_editor(&editors, &app.engine.config.editor.default)
        .expect("the fixture always has a stand-in editor");
    assert_eq!(
        editor.command,
        dux_core::test_provider::HARMLESS_EDITOR_COMMAND
    );
    app.open_worktree_in_editor(&path, "agent", &editor)
        .expect("the stand-in launches");

    let mut real = editor.clone();
    real.command = "code".to_string();
    let err = app
        .open_worktree_in_editor(&path, "agent", &real)
        .unwrap_err();
    assert!(err.to_string().starts_with("test guard:"), "{err}");
}

/// The Pull requests modal as it opens for `session_id`.
pub(crate) fn pull_requests_prompt(session_id: &str) -> crate::app::PullRequestsPrompt {
    crate::app::PullRequestsPrompt {
        session_id: session_id.to_string(),
        view: crate::app::PullRequestsView::PullRequests,
        cursor: 0,
        show_hidden: false,
    }
}

/// A pull request dux found, as the sync would record it: `owner/repo#number`
/// on github.com, titled `title`.
pub(crate) fn found_pr(
    owner_repo: &str,
    number: u64,
    state: dux_core::model::PrState,
    title: &str,
) -> crate::model::AgentPr {
    crate::model::AgentPr::found(
        &dux_core::model::PrInfo {
            number,
            state,
            title: title.to_string(),
            host: "github.com".to_string(),
            owner_repo: owner_repo.to_string(),
            url: format!("https://github.com/{owner_repo}/pull/{number}"),
            ..Default::default()
        },
        Utc::now(),
    )
}

/// The repository every test app is built on never signs a commit, even for a
/// developer whose global config signs everything: the app's own git commands
/// inherit that global config, so the answer has to live in the repository.
#[test]
fn the_shared_fixture_repository_never_signs_under_a_signing_global_config() {
    let dir = tempfile::tempdir().expect("tempdir");
    let global = dir.path().join("global-gitconfig");
    std::fs::write(
        &global,
        "[commit]\n\tgpgsign = true\n[tag]\n\tgpgsign = true\n",
    )
    .expect("write the simulated global config");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).expect("repo dir");
    init_test_repo(&repo);
    for key in ["commit.gpgsign", "tag.gpgsign"] {
        let out = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["config", "--get", key])
            .env("GIT_CONFIG_GLOBAL", &global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .output()
            .expect("run git config");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "false",
            "{key} in the shared fixture repository"
        );
    }
}

#[test]
fn init_test_repo_matches_fresh_git_init_and_isolates_callers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fresh = dir.path().join("fresh");
    let fast_a = dir.path().join("fast-a");
    let fast_b = dir.path().join("fast-b");
    for repo in [&fresh, &fast_a, &fast_b] {
        std::fs::create_dir_all(repo).expect("repo dir");
    }
    init_test_repo_with_git(&fresh);
    init_test_repo(&fast_a);
    init_test_repo(&fast_b);

    run_git(&fast_a, &["fsck", "--full", "--strict"]);
    assert_eq!(
        run_git_output(&fast_a, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
        run_git_output(&fresh, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
    );
    assert_eq!(
        run_git_output(&fast_a, &["log", "-1", "--format=%an|%ae|%cn|%ce|%s|%T"]),
        run_git_output(&fresh, &["log", "-1", "--format=%an|%ae|%cn|%ce|%s|%T"]),
    );
    assert_eq!(
        run_git_output(&fast_a, &["rev-list", "--count", "HEAD"]),
        run_git_output(&fresh, &["rev-list", "--count", "HEAD"]),
    );
    assert_eq!(
        run_git_output(&fast_a, &["status", "--porcelain=v1", "-z"]),
        run_git_output(&fresh, &["status", "--porcelain=v1", "-z"]),
    );

    let sorted_local_config = |repo: &Path| {
        let mut lines: Vec<String> = run_git_output(repo, &["config", "--local", "--list"])
            .lines()
            .map(str::to_string)
            .collect();
        lines.sort();
        lines
    };
    assert_eq!(sorted_local_config(&fast_a), sorted_local_config(&fresh));

    let toplevel = PathBuf::from(run_git_output(&fast_a, &["rev-parse", "--show-toplevel"]))
        .canonicalize()
        .expect("canonical toplevel");
    assert_eq!(toplevel, fast_a.canonicalize().expect("canonical fast_a"));

    // Mutating one repository leaves another initialized from the template untouched.
    let head_b_before = run_git_output(&fast_b, &["rev-parse", "HEAD"]);
    run_git(&fast_a, &["checkout", "-b", "topic"]);
    run_git(&fast_a, &["commit", "--allow-empty", "-m", "second"]);
    let wt = dir.path().join("wt-a");
    let head_a = run_git_output(&fast_a, &["rev-parse", "HEAD"]);
    run_git(
        &fast_a,
        &[
            "worktree",
            "add",
            "-b",
            "wt-branch",
            wt.to_string_lossy().as_ref(),
            &head_a,
        ],
    );
    assert_eq!(
        run_git_output(&fast_b, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
        "main"
    );
    assert_eq!(
        run_git_output(&fast_b, &["rev-list", "--count", "HEAD"]),
        "1"
    );
    assert_eq!(
        run_git_output(&fast_b, &["rev-parse", "HEAD"]),
        head_b_before
    );
}

/// Run a sleeping shell as terminal `id` owned by `owner`, placed after every
/// terminal already running, and rebuild the agents list. A project or
/// standalone terminal becomes a row of the list; a session's lives in its
/// agent's dock.
pub(crate) fn add_terminal(app: &mut App, id: &str, owner: dux_core::model::TerminalOwner) {
    let client = crate::pty::PtyClient::spawn(
        "/bin/sh",
        &["-c".to_string(), "sleep 30".to_string()],
        std::path::Path::new("."),
        24,
        80,
        100,
    )
    .expect("spawn pty");
    let sort_order = app
        .engine
        .companion_terminals
        .values()
        .map(|terminal| terminal.sort_order + 1)
        .max()
        .unwrap_or(0);
    // A project or standalone terminal is a row of the agents list of its own,
    // as the engine opens one.
    if owner.is_list_row() {
        app.engine
            .terminal_rows
            .open(owner.clone(), id, sort_order, None);
    }
    app.engine.companion_terminals.insert(
        id.to_string(),
        dux_core::model::CompanionTerminal {
            owner,
            label: id.to_string(),
            foreground_cmd: None,
            client,
            sort_order,
            created_at: Utc::now(),
        },
    );
    app.rebuild_left_items();
}

pub(crate) fn bindings_with_overrides(overrides: &[(Action, &[&str])]) -> RuntimeBindings {
    RuntimeBindings::new(|action| {
        if let Some((_, keys)) = overrides.iter().find(|(candidate, _)| *candidate == action) {
            return keys
                .iter()
                .map(|key| crokey::parse(key).expect("valid test binding"))
                .collect();
        }
        BINDING_DEFS
            .iter()
            .find(|d| d.action == action)
            .map_or_default(|d| d.default_keys.to_vec())
    })
}

pub(crate) fn complete_create_agent_branch_inspection(
    app: &mut App,
    branch: &str,
    leading_branch: &str,
) {
    let project = app.engine.projects[0].clone();
    app.engine
        .worker_tx
        .send(WorkerEvent::CreateAgentBranchInspected {
            project,
            result: Ok(CreateAgentBranchInspection {
                current_branch: branch.to_string(),
                leading_branch: leading_branch.to_string(),
                copy_start_warning: None,
            }),
            status_op_id: None,
        })
        .unwrap();
    app.drain_events();
    // The branch it found is saved on a worker before the create goes on.
    crate::app::test_support::finish_ui_jobs(app);
}

pub(crate) fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

pub(crate) fn install_mouse_layout(app: &mut App) {
    app.mouse_layout = MouseLayoutState {
        body: Rect::new(0, 0, 100, 20),
        left: Rect::new(0, 0, 20, 20),
        center: Rect::new(20, 0, 57, 20),
        right: Rect::new(77, 0, 23, 20),
        left_list: Rect::new(1, 1, 18, 10),
        // Synthetic identity map (one row per item) so these plumbing tests
        // keep their 1:1 row->item expectations; the real two-line mapping is
        // covered by `left_row_to_item`'s own unit tests and a render test.
        left_row_to_item: (0..10usize).collect(),
        focused_term: Some(Rect::new(21, 1, 55, 16)),
        other_term: None,
        takeover_button: None,
        dormant_tab_button: None,
        dormant_card_acts: Vec::new(),
        pr_banner: None,
        unstaged_list: Some(Rect::new(78, 1, 21, 8)),
        staged_list: Some(Rect::new(78, 9, 21, 5)),
        commit_area: Some(Rect::new(77, 14, 23, 6)),
        commit_text_area: Some(Rect::new(78, 15, 21, 4)),
        ..MouseLayoutState::default()
    };
}

/// Three active agents and one detached one, so the agent list is three
/// reorderable rows followed by the Inactive toggle. With the synthetic
/// identity mouse map installed, row `y = left_list.y + i` is item `i`.
pub(crate) fn drag_test_app() -> App {
    let mut app = test_app(default_bindings());
    let now = Utc::now();
    app.engine.sessions.clear();
    for id in ["s1", "s2", "s3"] {
        app.engine
            .sessions
            .push(filter_test_session(id, id, "p1", now));
    }
    let mut quiet = filter_test_session("s4", "s4", "p1", now);
    quiet.status = crate::model::SessionStatus::Detached;
    app.engine.sessions.push(quiet);
    app.rebuild_left_items();
    install_mouse_layout(&mut app);
    app
}

/// The screen row carrying agent-list item `index` under the identity map.
pub(crate) fn left_row_y(app: &App, index: usize) -> u16 {
    app.mouse_layout.left_list.y + usize_to_u16_wrapping(index)
}

/// The drag test list with agent-list filter `query`: s1 works in
/// `acme/web` and has a pull request from `acme/infra`, s2 works in
/// `acme/infra`, so `infra` finds s2 first and s1 after it.
pub(crate) fn filtered_by_repository(sort: &str, query: &str) -> App {
    let mut app = drag_test_app();
    app.engine.config.ui.agent_sort = sort.to_string();
    let remote = |owner_repo: &str| dux_core::git::GitHubRemote {
        host: "github.com".to_string(),
        owner_repo: owner_repo.to_string(),
    };
    app.engine
        .pr_own_repos
        .insert("s1".to_string(), remote("acme/web"));
    app.engine
        .pr_own_repos
        .insert("s2".to_string(), remote("acme/infra"));
    app.engine.agent_prs.insert(
        "s1".to_string(),
        vec![crate::app::test_support::found_pr(
            "acme/infra",
            4190,
            dux_core::model::PrState::Open,
            "ingress",
        )],
    );
    app.agent_filter = Some(TextInput::with_text(query.to_string()));
    app.rebuild_left_items();
    app
}

pub(crate) fn stored_order(app: &App) -> Vec<&str> {
    app.engine.sessions.iter().map(|s| s.id.as_str()).collect()
}

pub(crate) fn install_command_overlay(app: &mut App, items: usize) {
    app.overlay_layout.active = OverlayMouseLayout::Command {
        input: Rect::new(15, 7, 70, 1),
        list: Rect::new(15, 9, 70, 6),
        items,
        offset: 0,
    };
}

/// Drain the app's events until `done` holds or `timeout` elapses,
/// panicking with `what` if the condition never becomes true.
pub(crate) fn drain_until_with_timeout(
    app: &mut App,
    what: &str,
    timeout: std::time::Duration,
    mut done: impl FnMut(&App) -> bool,
) {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        app.drain_events();
        if done(app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    app.drain_events();
    assert!(
        done(app),
        "timed out waiting for {what}; status: {:?}",
        app.status.text()
    );
}

pub(crate) fn drain_until(app: &mut App, what: &str, done: impl FnMut(&App) -> bool) {
    drain_until_with_timeout(app, what, std::time::Duration::from_secs(10), done);
}

/// Drain worker events one at a time until `done` holds, or panic with
/// `what` after ten seconds. One at a time because a dispatched busy is
/// followed on the channel by its worker's final: draining both would read
/// the final and never see the busy this looks for.
pub(crate) fn drain_worker_events_until(
    app: &mut App,
    what: &str,
    mut done: impl FnMut(&App) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if done(app) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {what}; status: {:?}",
            app.status.text()
        );
        if !app.drain_one_worker_event() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

pub(crate) fn install_resource_monitor_overlay(app: &mut App, items: usize) {
    app.overlay_layout.active = OverlayMouseLayout::ResourceMonitor {
        list: Rect::new(11, 6, 58, 8),
        items,
        offset: 0,
    };
}

pub(crate) fn startup_command_logs_prompt() -> StartupCommandLogPrompt {
    StartupCommandLogPrompt {
        return_to: None,
        scope_label: dux_core::prose::Prose::new().text("demo"),
        entries: vec![
            crate::startup::StartupCommandLogEntry {
                path: PathBuf::from("/tmp/startup-command.log"),
                display_name: "startup-command.log".to_string(),
                modified_at: None,
            },
            crate::startup::StartupCommandLogEntry {
                path: PathBuf::from("/tmp/install.log"),
                display_name: "install.log".to_string(),
                modified_at: None,
            },
        ],
        selected: 0,
        filter: TextInput::new(),
        searching: false,
        content: (0..30)
            .map(|line| format!("startup command output line {line}"))
            .collect::<Vec<_>>()
            .join("\n"),
        scroll_offset: 0,
        wrap_width: 0,
        wrapped: Vec::new(),
        focus: StartupCommandLogFocus::List,
    }
}

pub(crate) fn install_rename_overlay(app: &mut App) {
    app.overlay_layout.active = OverlayMouseLayout::RenameSession {
        input: Rect::new(24, 10, 30, 1),
        checkbox: Some(OverlayCheckbox {
            id: OverlayCheckboxId::RenameSessionBranch,
            rect: Rect::new(24, 12, 34, 2),
        }),
    };
}

pub(crate) fn sample_runtime(
    id: RuntimeTargetId,
    kind: KillableRuntimeKind,
    label: &str,
    context: &str,
) -> KillableRuntime {
    KillableRuntime {
        id,
        kind,
        label: label.to_string(),
        context: dux_core::prose::Prose::new().text(context),
        search_text: format!("{label} {context}"),
    }
}

pub(crate) fn init_git_repo_with_modified_file(
    app: &App,
    relative_path: &str,
    original: &str,
    updated: &str,
) {
    let worktree = std::path::Path::new(
        app.engine.sessions[0]
            .managed_worktree()
            .expect("managed test session"),
    );
    std::fs::create_dir_all(worktree).expect("worktree dir");

    dux_core::test_git::fixture_git()
        .args(["init", "-b", "main"])
        .current_dir(worktree)
        .output()
        .expect("git init");
    dux_core::test_git::fixture_git()
        .args(["config", "user.email", "test@example.com"])
        .current_dir(worktree)
        .output()
        .expect("git email");
    dux_core::test_git::fixture_git()
        .args(["config", "user.name", "Test User"])
        .current_dir(worktree)
        .output()
        .expect("git name");

    let file_path = worktree.join(relative_path);
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent).expect("file parent");
    }
    std::fs::write(&file_path, original).expect("write original");
    dux_core::test_git::fixture_git()
        .args(["add", relative_path])
        .current_dir(worktree)
        .output()
        .expect("git add");
    dux_core::test_git::fixture_git()
        .args(["commit", "-m", "initial"])
        .current_dir(worktree)
        .output()
        .expect("git commit");

    std::fs::write(&file_path, updated).expect("write updated");
}

/// Turn the selected agent into a STANDALONE one, in a folder of the
/// caller's choosing, so the key-driven git actions can be pointed at an
/// agent that has no branch.
pub(crate) fn select_standalone_agent(app: &mut App, folder: &std::path::Path) {
    app.selected_left = 1;
    let session = app
        .engine
        .sessions
        .get_mut(0)
        .expect("the fixture has an agent");
    session.title = Some("notes".to_string());
    session.workspace = dux_core::model::AgentWorkspace::Folder(
        dux_core::model::FolderWorkspace::chosen(folder.to_string_lossy().to_string()),
    );
}

/// Point the selected agent at a real repository holding one modified file,
/// with that file selected in the changes pane, so the diff actions have
/// something to open.
pub(crate) fn select_a_modified_file_in_a_repo(app: &mut App, repo: &std::path::Path) {
    let git = |args: &[&str]| {
        dux_core::test_git::fixture_git()
            .args(args)
            .current_dir(repo)
            .output()
            .expect("git");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test User"]);
    std::fs::write(repo.join("notes.md"), "hello\n").expect("write");
    git(&["add", "notes.md"]);
    git(&["commit", "-m", "initial"]);
    std::fs::write(repo.join("notes.md"), "hello\nworld\n").expect("write");

    select_standalone_agent(app, repo);
    app.engine.folder_repo_statuses.insert(
        app.engine.sessions[0].id.clone(),
        dux_core::git::FolderRepoStatus::WorkingRepo,
    );
    app.engine.unstaged_files = vec![changed_file("notes.md", "M", 1, 0)];
    app.right_section = RightSection::Unstaged;
    app.files_index = 0;
}

/// Build an Active agent session in the given project with a non-existent
/// worktree (so a reconnect triggered by Enter fails safely without spawning a
/// PTY). Used by the agent-filter tests below.
pub(crate) fn filter_test_session(
    id: &str,
    branch: &str,
    project_id: &str,
    now: chrono::DateTime<Utc>,
) -> AgentSession {
    AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: ProviderKind::from_str("codex"),
        title: None,
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: true,
        status: SessionStatus::Active,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: project_id.to_string(),
            project_path: Some(format!("/tmp/does-not-exist/{project_id}")),
            source_branch: "main".to_string(),
            branch_name: branch.to_string(),
            initial_branch: branch.to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: format!("/tmp/does-not-exist/{id}"),
        }),
    }
}

pub(crate) fn filtered_branches(app: &App) -> Vec<String> {
    app.left_items()
        .iter()
        .filter_map(|item| match item {
            LeftItem::Session(i) => Some(
                app.engine.sessions[*i]
                    .branch_name()
                    .expect("managed test session")
                    .to_string(),
            ),
            LeftItem::Terminal(_) | LeftItem::InactiveToggle => None,
        })
        .collect()
}

/// The branch the inspection found is saved to the session database on a
/// worker: the create waits, with a busy, and goes on once it is saved.
/// Send the branch inspection's answer for the selected project and
/// apply it, leaving the base save out on its worker.
pub(crate) fn inspect_and_hold_the_save(app: &mut App) -> Project {
    let project = app.selected_project().cloned().expect("selected project");
    app.begin_new_agent_for_project(project.clone());
    app.engine
        .worker_tx
        .send(WorkerEvent::CreateAgentBranchInspected {
            project: project.clone(),
            result: Ok(CreateAgentBranchInspection {
                current_branch: "main".to_string(),
                leading_branch: "main".to_string(),
                copy_start_warning: None,
            }),
            status_op_id: None,
        })
        .unwrap();
    app.drain_events();
    project
}

/// Push a second, agent-less project onto the fixture's engine so the chooser
/// has more than one row. Returns its id.
pub(crate) fn add_agentless_project(app: &mut App, id: &str, name: &str) -> String {
    app.engine.projects.push(Project {
        id: id.to_string(),
        name: name.to_string(),
        path: format!("/tmp/{id}"),
        explicit_default_provider: None,
        default_provider: ProviderKind::from_str("codex"),
        leading_branch: Some("main".to_string()),
        auto_reopen_agents: None,
        startup_command: None,
        env: BTreeMap::default(),
        current_branch: "main".to_string(),
        branch_status: ProjectBranchStatus::Unknown,
        path_missing: false,
        created_at: None,
    });
    id.to_string()
}

/// The file index a changes row draws: its `f<index>.txt` name in the pane.
pub(crate) fn drawn_changes_file(row: &str) -> Option<usize> {
    let end = row.find(".txt")?;
    row[..end]
        .rsplit(|ch: char| !ch.is_ascii_digit())
        .next()
        .filter(|digits| !digits.is_empty())?
        .parse()
        .ok()
}

/// The drawn rect of `section`'s list in the last frame.
pub(crate) fn drawn_changes_list(app: &App, section: RightSection) -> Rect {
    match section {
        RightSection::Staged => app.mouse_layout.staged_list,
        _ => app.mouse_layout.unstaged_list,
    }
    .unwrap_or_else(|| panic!("the {section:?} list is drawn"))
}

/// An app whose `section` lists 60 files with the last selected, drawn once:
/// answers the list's rect, the row one below its top, and the file index
/// that row draws. Fails unless the frame shows the list scrolled down to
/// the selected last file.
pub(crate) fn a_scrolled_changes_list(section: RightSection) -> (App, Rect, u16, usize) {
    let mut app = test_app(default_bindings());
    app.selected_left = 1;
    app.focus = FocusPane::Files;
    app.right_section = section;
    let files = (0..60)
        .map(|index| changed_file(&format!("f{index}.txt"), "M", 1, 0))
        .collect();
    match section {
        RightSection::Staged => app.engine.staged_files = files,
        _ => app.engine.unstaged_files = files,
    }
    app.files_index = 59;

    let painted = screen(&render_at(&mut app, 120, 40));
    let list = drawn_changes_list(&app, section);
    let drawn_at = |y: u16| {
        let row = painted.lines().nth(usize::from(y)).unwrap_or_default();
        drawn_changes_file(row)
            .unwrap_or_else(|| panic!("{section:?}: row {y} draws a file name; got: {row}"))
    };
    assert!(
        drawn_at(list.y) > 0,
        "{section:?}: the list is scrolled down from its first file"
    );
    assert!(
        (list.y..list.y + list.height).any(|y| drawn_at(y) == 59),
        "{section:?}: the selected last file is drawn"
    );
    let y = list.y + 1;
    let drawn = drawn_at(y);
    assert!(
        drawn < 59,
        "{section:?}: the clicked row is above the selected last file"
    );
    (app, list, y, drawn)
}

pub(crate) fn two_active_agents_app() -> App {
    use crate::model::SessionStatus;
    let mut app = test_app(default_bindings());
    let mut second = app.engine.sessions[0].clone();
    second.id = "session-2".to_string();
    second
        .workspace
        .as_managed_mut()
        .expect("managed test session")
        .branch_name = "second-branch".to_string();
    app.engine.sessions.push(second);
    for id in app
        .engine
        .sessions
        .iter()
        .map(|s| s.id.clone())
        .collect::<Vec<_>>()
    {
        app.engine.mark_session_status(&id, SessionStatus::Active);
    }
    app.focus = FocusPane::Left;
    app.rebuild_left_items();
    app
}

/// Wire a `cat -v` child that first enables the given DECSET modes as the
/// selected session's provider, install the synthetic layout, and wait
/// until the embedded terminal has parsed the mode sets. `cat -v` echoes
/// every byte the child receives in caret notation, so the child's own
/// grid is the proof of what was forwarded.
pub(crate) fn install_mouse_forward_child(app: &mut App, decsets: &str) {
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let cmd = format!("stty raw -echo; printf '{decsets}'; exec cat -v");
    let client = PtyClient::spawn(
        "/bin/sh",
        &["-c".to_string(), cmd],
        std::path::Path::new("."),
        24,
        80,
        100,
    )
    .expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.selected_left = 1;
    app.session_surface = SessionSurface::Agent;
    app.center_mode = CenterMode::Agent;
    install_mouse_layout(app);
    if decsets.is_empty() {
        // No modes to wait for; give the shell a moment to exec cat.
        std::thread::sleep(std::time::Duration::from_millis(250));
        return;
    }
    for _ in 0..400 {
        if app
            .selected_terminal_surface_client()
            .is_some_and(dux_core::pty::PtyClient::has_mouse_mode)
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child never enabled mouse tracking");
}

pub(crate) fn forwarded_echo(app: &App) -> String {
    app.selected_terminal_surface_client()
        .expect("provider")
        .snapshot()
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect()
}

/// Poll until the child has echoed `needle`, returning the rendered grid.
pub(crate) fn wait_for_forwarded_echo(app: &App, needle: &str) -> String {
    let mut rendered = String::new();
    for _ in 0..400 {
        rendered = forwarded_echo(app);
        if rendered.contains(needle) {
            return rendered;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child never echoed {needle:?}; grid was: {rendered:?}");
}

/// Swap in an opener that records the addresses it is asked for instead of
/// launching a browser, and hand back the receiving end.
pub(crate) fn recording_opener(app: &mut App) -> std::sync::mpsc::Receiver<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    app.url_opener = std::sync::Arc::new(move |url: &str| {
        let _ = tx
            .lock()
            .expect("the recording opener's channel")
            .send(url.to_string());
        Ok(())
    });
    rx
}

/// Paint cells of the rendered snapshot with an OSC 8 address on them, as
/// the emulator would after the child emitted a link, and stamp the buffer
/// as belonging to the surface on screen (which is what the hit test
/// requires before it will read a cell at all).
pub(crate) fn install_linked_cells(app: &mut App, uri: &str, cells: &[(u16, u16, &str)]) {
    let last_id = app.selected_terminal_surface_id();
    let snapshot = app.part_snapshots.get_mut(app.focused_part());
    snapshot.buf.rows = 16;
    snapshot.buf.cols = 55;
    snapshot.buf.links = vec![uri.to_string()];
    snapshot.buf.cells = cells
        .iter()
        .map(|(row, col, symbol)| crate::pty::SnapshotCell {
            row: *row,
            col: *col,
            symbol: (*symbol).into(),
            fg: crate::pty::CellColor::Reset,
            bg: crate::pty::CellColor::Reset,
            modifier: crate::pty::CellModifier::default(),
            link: Some(0),
        })
        .collect();
    snapshot.last_id = last_id;
}

/// The common case: one linked cell at grid (4, 9), which the synthetic
/// layout puts under screen point (30, 5).
pub(crate) fn install_linked_cell(app: &mut App, row: u16, col: u16, symbol: &str, uri: &str) {
    install_linked_cells(app, uri, &[(row, col, symbol)]);
}

/// Wait for the opener to be asked for one address, or say what happened.
pub(crate) fn opened_url(rx: &std::sync::mpsc::Receiver<String>) -> String {
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .expect("the opener must be asked for the address the gesture landed on")
}

pub(crate) fn nothing_opened(rx: &std::sync::mpsc::Receiver<String>) {
    match rx.recv_timeout(std::time::Duration::from_millis(300)) {
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        other => panic!("nothing should have been opened, got {other:?}"),
    }
}

/// Give the selected agent a known pull request and put the banner's band
/// where the render pass would: the bottom lane of the center pane, one row
/// tall, spanning its width.
pub(crate) fn install_pr_banner(app: &mut App) -> String {
    use crate::model::{PrInfo, PrState};

    let session_id = app.engine.sessions[0].id.clone();
    let url = "https://github.com/owner/repo/pull/42".to_string();
    app.engine.agent_prs.insert(
        session_id,
        vec![crate::model::AgentPr::found(
            &PrInfo {
                number: 42,
                state: PrState::Open,
                title: "Teach the banner to open its pull request".to_string(),
                host: "github.com".to_string(),
                owner_repo: "owner/repo".to_string(),
                url: url.clone(),
                ..Default::default()
            },
            chrono::Utc::now(),
        )],
    );
    app.mouse_layout.pr_banner = Some(Rect::new(20, 19, 57, 1));
    url
}

/// Pump the engine until the status line says `needle`, or say what it said
/// instead. The open is a keyed busy answered by a worker, so the final
/// arrives on a later drain.
pub(crate) fn wait_for_status(app: &mut App, needle: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        app.drain_events();
        if app.status.message().contains(needle) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let message = app.status.message().clone();
    assert!(
        message.contains(needle),
        "expected a status containing {needle:?}, got {message:?}"
    );
    message
}

/// Press and release on the band, the gesture that opens it.
pub(crate) fn click_band(app: &mut App, column: u16, row: u16) {
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), column, row));
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), column, row));
}

/// Build an SGR press with modifier bits, 1-based like the wire.
pub(crate) fn sgr_press(cb: u16, cx: u16, cy: u16) -> Vec<u8> {
    format!("\x1b[<{cb};{cx};{cy}M").into_bytes()
}

pub(crate) fn interactive_link_app() -> (App, std::sync::mpsc::Receiver<String>) {
    let mut app = test_app(default_bindings());
    install_mouse_forward_child(&mut app, "\\033[?1000h");
    app.input_target = InputTarget::Agent;
    app.fullscreen_overlay = FullscreenOverlay::Agent;
    app.set_focused_pty_size((16, 55));
    let rx = recording_opener(&mut app);
    install_linked_cell(&mut app, 4, 9, "P", "https://example.com/pr/1");
    (app, rx)
}

/// Spawn a child that prints exactly what the test feeds it and nothing
/// else, so output arrives ON DEMAND instead of on the child's own
/// schedule. `stty -echo` is what makes it exact: with echo left on, the
/// line driver prints each fed line once and `cat` prints it again, and the
/// row arithmetic these tests assert measures the double. That is not
/// hypothetical: feeding 40 lines without waiting for the `stty` produced
/// 57 lines of history instead of 16, because the write beat the shell to
/// it. The `READY` sentinel is printed AFTER the `stty`, so blocking on it
/// proves echo is off before anything is fed.
pub(crate) fn install_feedable_pty(app: &mut App) {
    install_feedable_pty_with_scrollback(app, 1000);
}

/// The same fixture with an explicit scrollback capacity, so a test can
/// SATURATE the history ring without feeding ten thousand lines.
pub(crate) fn install_feedable_pty_with_scrollback(app: &mut App, scrollback: usize) {
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let args = vec![
        "-c".to_string(),
        "stty -echo; printf 'READY\\n'; cat".to_string(),
    ];
    let client = PtyClient::spawn(
        "/bin/sh",
        &args,
        std::path::Path::new("."),
        24,
        80,
        scrollback,
    )
    .expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.session_surface = SessionSurface::Agent;
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        if app
            .part_snapshots
            .main
            .buf
            .cells
            .iter()
            .any(|c| c.row == 0 && c.col == 0 && c.symbol == "R")
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("PTY child never reached its READY sentinel within 2s");
}

/// Feed `text` to the child and block until the grid has exactly `total`
/// lines of scrollback. Waiting on the history depth rather than on a sleep
/// means the test waits for the fact it depends on: history only grows when
/// alacritty actually scrolls a line off the top, which is precisely the
/// event these tests are about.
pub(crate) fn feed_until_history(app: &mut App, text: &str, total: usize) {
    if let Some(provider) = app.selected_terminal_surface_client() {
        let _ = provider.write_bytes(text.as_bytes());
    }
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        // Also drawable, or a test that renders next gets the loading card.
        if app.part_snapshots.main.buf.scrollback_total == total && surface_has_output(app) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!(
        "PTY reached {} lines of scrollback, expected {total}",
        app.part_snapshots.main.buf.scrollback_total
    );
}

/// The viewport row whose text starts with `needle`, read from the live
/// snapshot. Scanned rather than hardcoded so the tests assert the
/// translation, not a hand-computed grid layout.
pub(crate) fn snapshot_row_of(app: &mut App, needle: &str) -> u16 {
    app.refresh_snapshot_buf();
    let mut rows: std::collections::BTreeMap<u16, String> = std::collections::BTreeMap::new();
    for cell in &app.part_snapshots.main.buf.cells {
        rows.entry(cell.row).or_default().push_str(&cell.symbol);
    }
    rows.into_iter()
        .find(|(_, line)| line.trim().starts_with(needle))
        .map_or_else(|| panic!("no viewport row holds {needle}"), |(row, _)| row)
}

/// Select one row's text and stamp the frame it was read in, exactly as a
/// mouse drag does.
pub(crate) fn select_row(app: &mut App, row: u16, last_col: u16) {
    app.terminal_selection = Some(TerminalSelection {
        anchor: TermGridPos { row, col: 0 },
        end: TermGridPos { row, col: last_col },
        dragging: false,
        origin: app.snapshot_selection_origin(),
        part: crate::app::CenterPart::Main,
    });
}

/// Fill the grid and park 16 lines in history, then hand back the viewport
/// row holding `L30`.
pub(crate) fn fill_and_select_l30(app: &mut App) -> u16 {
    install_feedable_pty(app);
    let mut fill = String::new();
    for n in 0..40 {
        let _ = writeln!(fill, "L{n:02}");
    }
    // 41 lines (40 fed plus the READY sentinel) through a 24-row grid,
    // with the trailing newline pushing the cursor onto a 42nd row, leaves
    // 18 lines in history (measured, not derived).
    feed_until_history(app, &fill, 18);
    let row = snapshot_row_of(app, "L30");
    select_row(app, row, 2);
    assert_eq!(
        app.terminal_selection_text(),
        "L30",
        "the fixture must start by selecting the text it names"
    );
    row
}

/// Feed `text` and block until `needle` has appeared in the viewport. The
/// sibling `feed_until_history` cannot be used once the ring is SATURATED:
/// history stops moving there, so a wait on its depth returns before the
/// child has finished writing.
pub(crate) fn feed_until_row_present(app: &mut App, text: &str, needle: &str) {
    if let Some(provider) = app.selected_terminal_surface_client() {
        let _ = provider.write_bytes(text.as_bytes());
    }
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        let mut rows: std::collections::BTreeMap<u16, String> = std::collections::BTreeMap::new();
        for cell in &app.part_snapshots.main.buf.cells {
            rows.entry(cell.row).or_default().push_str(&cell.symbol);
        }
        if rows.values().any(|line| line.trim().starts_with(needle)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("PTY never showed {needle} within 2s");
}

/// A grid whose scrollback ring is FULL, holding L00..L39 with L30 selected.
pub(crate) fn app_with_saturated_scrollback() -> App {
    let mut app = test_app(default_bindings());
    install_feedable_pty_with_scrollback(&mut app, 5);
    let mut fill = String::new();
    for n in 0..40 {
        let _ = writeln!(fill, "L{n:02}");
    }
    feed_until_row_present(&mut app, &fill, "L39");
    app.refresh_snapshot_buf();
    assert_eq!(
        app.part_snapshots.main.buf.scrollback_total, 5,
        "test premise: the ring must be at capacity, not merely deep"
    );
    let row = snapshot_row_of(&mut app, "L30");
    select_row(&mut app, row, 2);
    assert_eq!(
        app.terminal_selection_text(),
        "L30",
        "the fixture must start by selecting the text it names"
    );
    app
}

/// Set `forward_scroll = true` on the selected agent's provider, so the wheel
/// and the page keys reach the child whatever it asked for.
pub(crate) fn forward_scroll_always(app: &mut App) {
    let provider = app.engine.sessions[0].provider.as_str().to_string();
    let entry = app
        .engine
        .config
        .providers
        .commands
        .entry(provider.clone())
        .or_insert_with(|| dux_core::config::ProviderCommandConfig {
            command: provider,
            ..Default::default()
        });
    entry.forward_scroll = dux_core::config::ScrollForwarding::Always;
}

/// Draw the whole widget tree so every mouse-geometry registry
/// (`mouse_layout`, `agent_tab_regions`) holds the rects a real frame
/// recorded.
pub(crate) fn draw_frame(app: &mut App, terminal: &mut ratatui::Terminal<TestBackend>) {
    terminal
        .draw(|frame| app.render(frame))
        .expect("render frame");
}

pub(crate) fn test_terminal() -> ratatui::Terminal<TestBackend> {
    ratatui::Terminal::new(TestBackend::new(100, 30)).expect("terminal")
}

pub(crate) fn seed_input_tab(
    app: &mut App,
    session_id: &str,
    tab_id: &str,
    provider: &str,
    order: i64,
) {
    app.engine.agent_tabs.insert(
        TabId::new(tab_id),
        crate::model::AgentTab {
            id: tab_id.to_string(),
            session_id: session_id.to_string(),
            provider: ProviderKind::from_str(provider),
            sort_order: order,
            created_at: Utc::now(),
        },
    );
}

pub(crate) fn open_fake_diff(app: &mut App) {
    app.center_mode = CenterMode::Diff {
        lines: Arc::new(vec![Line::from("diff")]),
        scroll: 0,
        gutter_width: 0,
        worktree_path: String::new(),
        rel_path: String::new(),
    };
}

/// Insert a shell terminal named "shell" as "term-1", owned by session
/// `s1`, optionally carrying `foreground_cmd`.
pub(crate) fn add_shell_terminal(app: &mut App, foreground_cmd: Option<&str>) {
    let args: Vec<String> = vec![];
    app.engine.companion_terminals.insert(
        "term-1".to_string(),
        crate::app::CompanionTerminal {
            owner: dux_core::model::TerminalOwner::Session("s1".to_string()),
            label: "shell".to_string(),
            foreground_cmd: foreground_cmd.map(str::to_string),
            client: PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 24, 80, 1_000)
                .expect("spawn terminal"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        },
    );
}

/// Open the palette with `filter` typed and the cursor on `selected`.
pub(crate) fn palette_app(filter: &str, selected: usize) -> App {
    let mut app = test_app(default_bindings());
    app.prompt = PromptState::Command {
        input: TextInput::with_text(filter.to_string()),
        selected,
    };
    app
}

pub(crate) fn palette_names(app: &App, filter: &str) -> Vec<&'static str> {
    app.filtered_palette_commands(filter)
        .into_iter()
        .filter_map(|binding| binding.palette_name)
        .collect()
}

pub(crate) fn palette_selection(app: &App) -> usize {
    match &app.prompt {
        PromptState::Command { selected, .. } => *selected,
        other => panic!("expected the palette, got {other:?}"),
    }
}

/// Render the palette small enough to scroll, and hand back the app with
/// the layout the RENDERER recorded (offset included).
pub(crate) fn scrolled_palette(filter: &str, selected: usize) -> (App, Rect, usize) {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    let mut app = palette_app(filter, selected);
    let mut terminal = Terminal::new(TestBackend::new(160, 16)).expect("terminal");
    terminal
        .draw(|frame| app.render(frame))
        .expect("render frame");
    let (list, offset) = match app.overlay_layout.active {
        OverlayMouseLayout::Command { list, offset, .. } => (list, offset),
        ref other => panic!("expected the palette layout, got {other:?}"),
    };
    assert_eq!(list.height, 2, "fixture must overflow its viewport");
    (app, list, offset)
}

pub(crate) fn click_palette_row(app: &mut App, list: Rect, row: u16) {
    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        list.x + 2,
        list.y + row,
    ));
}

pub(crate) fn pinned_stored_pr(session_id: &str) -> dux_core::storage::StoredPr {
    dux_core::storage::StoredPr {
        session_id: session_id.to_string(),
        pr_number: 7,
        host: "github.com".to_string(),
        owner_repo: "o/r".to_string(),
        state: "OPEN".to_string(),
        title: "Pinned".to_string(),
        url: "https://github.com/o/r/pull/7".to_string(),
    }
}

/// Give the engine's memory `stored` as the agent's attached pull request.
pub(crate) fn attach_in_memory(app: &mut App, stored: &dux_core::storage::StoredPr) {
    let info = dux_core::model::PrInfo {
        number: stored.pr_number,
        title: stored.title.clone(),
        host: stored.host.clone(),
        owner_repo: stored.owner_repo.clone(),
        url: stored.url.clone(),
        ..Default::default()
    };
    let mut row = dux_core::model::AgentPr::found(&info, chrono::Utc::now());
    row.found = false;
    row.attached = true;
    app.engine
        .agent_prs
        .insert(stored.session_id.clone(), vec![row]);
}

/// A resolved pull request for `project`, as `gh` reports it.
pub(crate) fn resolved_pull_request(
    project: &dux_core::model::Project,
    number: u64,
    head: &str,
) -> ResolvedPullRequest {
    ResolvedPullRequest {
        project: project.clone(),
        host: "github.com".to_string(),
        owner_repo: "octocat/Hello-World".to_string(),
        number,
        title: "Fix issue".to_string(),
        state: "OPEN".to_string(),
        head_ref_name: head.to_string(),
        custom_name: None,
        review_copy: ReviewCopyConsent::default(),
        ask_id: None,
        project_remote: None,
    }
}

/// Registers a PR-lookup op the way `dispatch_pull_request_lookup` does,
/// without spawning the real `gh` worker.
pub(crate) fn register_pr_lookup_op(app: &mut App, project_name: &str) -> String {
    let op = dux_core::engine::status_op(format!("Resolving PR for project \"{project_name}\"..."))
        .resolve_in_handler(|o: &crate::app::PrLookupFinalOutcome| match o {
            crate::app::PrLookupFinalOutcome::HandedOff
            | crate::app::PrLookupFinalOutcome::Failed => dux_core::engine::Final::clear(),
        });
    let pending = op.pending_status();
    let op_id = op.id().to_string();
    app.pending_pr_lookup_ops.insert(op_id.clone(), op);
    app.pending_pr_lookup_op = crate::app::PrLookupWait::ThisScreen(op_id.clone());
    app.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    op_id
}

/// A browser in path-editing mode on `folder`, a plain folder.
pub(crate) fn browser_typing(app: &App, folder: &std::path::Path) -> PromptState {
    PromptState::BrowseProjects {
        purpose: crate::app::BrowsePurpose::AddProject,
        current_dir: PathBuf::from(&app.engine.projects[0].path),
        entries: Vec::new(),
        loading: false,
        selected: 0,
        filter: TextInput::new(),
        searching: false,
        editing_path: true,
        path_input: TextInput::with_text(folder.to_string_lossy().to_string()),
        tab_completions: Vec::new(),
        tab_index: 0,
        project_chooser: crate::app::StandaloneProjectChooser::default(),
    }
}

pub(crate) fn name_new_agent_prompt(app: &App, name: &str) -> PromptState {
    PromptState::NameNewAgent {
        request: CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        },
        input: TextInput::with_text(name.to_string()),
        randomize_name: false,
        randomized_name: None,
        copy_changes: false,
        uncommitted_files: None,
        copy_start_warning: None,
        review_copy: None,
        focus: NameNewAgentFocus::Input,
    }
}

/// Every way to start a standalone agent opens its name step first, for a
/// new folder dux creates.
pub(crate) fn assert_in_the_standalone_name_step(app: &App, note: &str) {
    match &app.prompt {
        PromptState::NameStandaloneAgent { folder, .. } => {
            assert_eq!(*folder, crate::app::StandaloneFolder::New, "{note}");
        }
        other => panic!("{note}: expected the standalone name step, got {other:?}"),
    }
}

/// Open the standalone folder browser, aim it at `folder`, and pick it.
/// That is the gesture the palette command, the agents-pane keys and the
/// project chooser all end in.
pub(crate) fn pick_standalone_folder(app: &mut App, folder: &std::path::Path) {
    app.open_standalone_agent_browser();
    aim_and_pick(app, folder);
}

/// Point an already-open folder browser at `folder` and pick it.
pub(crate) fn aim_and_pick(app: &mut App, folder: &std::path::Path) {
    match &mut app.prompt {
        PromptState::BrowseProjects { current_dir, .. } => {
            *current_dir = folder.to_path_buf();
        }
        other => panic!("expected the folder browser, got {other:?}"),
    }
    app.add_project_browser_current_directory();
}

/// Open the already-open browser's typed-path editor, put `folder` in it,
/// and confirm. The other way to choose a folder: the user types an
/// absolute path instead of navigating to it.
pub(crate) fn type_path_and_confirm(app: &mut App, folder: &std::path::Path) {
    // In the standalone picker the project list has the keys when there
    // are projects, so the user moves to the folder browser first.
    if matches!(
        &app.prompt,
        PromptState::BrowseProjects { project_chooser, .. } if project_chooser.focused
    ) {
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE))
            .expect("the focus key must be handled");
    }
    app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE))
        .expect("the path editor must open");
    match &mut app.prompt {
        PromptState::BrowseProjects {
            editing_path,
            path_input,
            ..
        } => {
            assert!(*editing_path, "the path editor must be engaged");
            path_input.set_text(folder.to_string_lossy().to_string());
        }
        other => panic!("expected the folder browser, got {other:?}"),
    }
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
        .expect("the confirm key must be handled");
    crate::app::test_support::finish_ui_jobs(app);
}

/// The ids of the terminal rows, top to bottom.
pub(crate) fn terminal_row_ids(app: &App) -> Vec<String> {
    app.left_rows
        .iter()
        .filter_map(|row| match row {
            LeftRow::Terminal(id) => Some(id.clone()),
            LeftRow::Agent(_) | LeftRow::InactiveToggle => None,
        })
        .collect()
}

/// The delete-agent dialog for the fixture session: its branch ticked, its
/// own branch name as the agent label, and nothing attached.
pub(crate) fn delete_agent_prompt_for_fixture_session(app: &App) -> PromptState {
    let branch = app.engine.sessions[0]
        .branch_name()
        .expect("managed test session")
        .to_string();
    PromptState::ConfirmDeleteAgent {
        offer: crate::app::DeleteBranchOffer::Pending,
        attached: Vec::new(),
        session_id: app.engine.sessions[0].id.clone(),
        agent_label: branch.clone(),
        target: crate::app::DeleteAgentTarget::Managed {
            branch_name: branch,
            worktree_shared: false,
        },
        focus: DeleteAgentFocus::Cancel,
        delete_worktree: false,
        delete_branch: Some(false),
        delete_other_branches: None,
    }
}

/// Write two startup-command runs for the test app's own agent, an hour
/// apart, and return `(older_name, newer_name)`. The mtimes are set
/// explicitly because the listing sorts by mtime first and two files
/// written back to back can share one.
pub(crate) fn seed_two_startup_runs(app: &App) -> (String, String) {
    let log_dir = crate::startup::agent_log_dir(&app.engine.paths, "project-1", "session-1");
    std::fs::create_dir_all(&log_dir).expect("log dir");
    let older = log_dir.join("20260515T010000Z-old.log");
    let newer = log_dir.join("20260515T020000Z-new.log");
    std::fs::write(&older, "old log").expect("old log");
    std::fs::write(&newer, "new log").expect("new log");
    let base = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_778_000_000);
    for (path, when) in [
        (&older, base),
        (&newer, base + std::time::Duration::from_secs(3600)),
    ] {
        std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open for mtime")
            .set_modified(when)
            .expect("set mtime");
    }
    (
        "20260515T010000Z-old.log".to_string(),
        "20260515T020000Z-new.log".to_string(),
    )
}

pub(crate) fn startup_logs_prompt(app: &App) -> &StartupCommandLogPrompt {
    match &app.prompt {
        PromptState::StartupCommandLogs(prompt) => prompt,
        other => panic!("expected the startup-log picker, got {other:?}"),
    }
}

/// Lines past the 65,535th wrapped row of a long startup log, the first
/// drawn at `scroll`.
pub(crate) const PAST_THE_U16_ROWS: (usize, u32) = (70_000, 69_000);

pub(crate) fn long_startup_log(prefix: &str) -> String {
    (0..PAST_THE_U16_ROWS.0)
        .map(|i| format!("{prefix} {i}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn clone_prompt_fields(app: &App) -> (String, String, String, CloneProjectFocus) {
    match &app.prompt {
        PromptState::CloneProject {
            address,
            destination,
            agent_name,
            focus,
            ..
        } => (
            address.text.clone(),
            destination.text.clone(),
            agent_name.text.clone(),
            *focus,
        ),
        other => panic!("expected the clone form, got {other:?}"),
    }
}

pub(crate) fn pr_offer(
    head_branch: &str,
    review_copy: dux_core::status_text::ReviewCopyOutlook,
) -> dux_core::pr_reference::PullRequestCloneFacts {
    dux_core::pr_reference::PullRequestCloneFacts {
        address: "https://github.com/acme/widget.git".to_string(),
        host: "github.com".to_string(),
        owner_repo: "acme/widget".to_string(),
        number: 3,
        title: "Fix the docs".to_string(),
        state: "OPEN".to_string(),
        head_branch: head_branch.to_string(),
        head_oid: None,
        review_copy,
    }
}

pub(crate) fn pr_form_mut(app: &mut App) -> &mut crate::app::PullRequestClone {
    match &mut app.prompt {
        PromptState::CloneProject {
            pull_request: Some(form),
            ..
        } => form,
        other => panic!("expected the pull request form, got {other:?}"),
    }
}

/// Hand the form a folder check's answer for the fields as they stand,
/// as the press that asked for it or as the check on open (`purpose`).
pub(crate) fn apply_pr_answer(
    app: &mut App,
    purpose: crate::app::pr_clone::PrFolderCheck,
    result: Result<
        (
            crate::app::PrFolder,
            Option<dux_core::status_text::ReviewCopyOutlook>,
        ),
        dux_core::status_text::StatusText,
    >,
) {
    let (_, destination, name, _) = clone_prompt_fields(app);
    let edits = pr_form(app).edits;
    pr_form_mut(app).check_purpose = purpose;
    app.apply_pr_clone_folder_answer(crate::app::PrCloneFolderAnswer {
        destination: destination.trim().to_string(),
        agent_name: name.trim().to_string(),
        edits,
        result,
    });
}

pub(crate) fn checkout_of(app: &App) -> crate::app::PrFolder {
    crate::app::PrFolder::Checkout {
        path: clone_prompt_fields(app).1,
    }
}

pub(crate) const PR_REFERENCE: &str = "https://github.com/acme/widget/pull/3";

/// Resolve `PR_REFERENCE` to no project and the given offer, then let the
/// folder check the form starts on open land.
pub(crate) fn open_pr_clone_form(
    app: &mut App,
    offer: dux_core::pr_reference::PullRequestCloneFacts,
) {
    app.apply_pull_request_reference_resolution(
        PR_REFERENCE.to_string(),
        "github.com/acme/widget",
        Ok(resolved(Vec::new())),
        Some(offer),
        None,
    );
    settle_pr_clone_check(app);
}

pub(crate) fn settle_pr_clone_check(app: &mut App) {
    drain_until(app, "pull request clone folder check", |app| {
        app.pr_clone_check_rx.is_none()
    });
    assert!(
        app.pr_clone_check_rx.is_none(),
        "the folder check never answered"
    );
}

pub(crate) fn pr_form(app: &App) -> &crate::app::PullRequestClone {
    match &app.prompt {
        PromptState::CloneProject {
            pull_request: Some(form),
            ..
        } => form,
        other => panic!("expected the pull request form, got {other:?}"),
    }
}

pub(crate) fn needed_outlook() -> dux_core::status_text::ReviewCopyOutlook {
    dux_core::status_text::ReviewCopyOutlook::Needed {
        reason: "busy".to_string(),
        branch: "fix-docs".to_string(),
        copy_branch: "fix-docs-review".to_string(),
        warning: dux_core::prose::Prose::new()
            .text("Branch ")
            .quoted("fix-docs")
            .text(" will be checked out in the project folder.")
            .into_segments(),
    }
}

pub(crate) fn app_with_start_folder(folder: &std::path::Path) -> App {
    let mut app = test_app(default_bindings());
    app.engine.config.defaults.start_directory = Some(folder.display().to_string());
    app
}

/// Helper: set up an App with a live PTY in interactive mode and
/// enough scrollback history so we can engage scroll mode.
pub(crate) fn app_with_scrolled_back_pty() -> App {
    let mut app = test_app(default_bindings());
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();

    // Spawn a shell that prints enough lines to fill the 5-row terminal
    // and produce scrollback history, then sleeps to stay alive.
    let args = vec![
        "-c".to_string(),
        "printf 'L1\\nL2\\nL3\\nL4\\nL5\\nL6\\nL7\\nL8\\nL9\\nL10\\n'; sleep 5".to_string(),
    ];
    let client =
        PtyClient::spawn("sh", &args, std::path::Path::new("."), 5, 40, 100).expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);

    // Enter interactive agent mode.
    app.input_target = InputTarget::Agent;
    app.session_surface = SessionSurface::Agent;
    app.fullscreen_overlay = FullscreenOverlay::Agent;
    app.set_focused_pty_size((5, 40));

    // Scroll back the way a user does. Poking `set_scrollback` directly
    // would move the VIEW without entering scroll mode, and scroll mode is
    // what gates typing now (a grid offset is not a mode: the child can
    // zero it, see `reconcile_scroll_mode`).
    enter_scroll_mode(&mut app, 3);
    assert!(
        app.selected_terminal_surface_client()
            .unwrap()
            .scrollback_offset()
            > 0,
        "test setup: should be scrolled back"
    );

    app
}

/// Helper: the same live PTY with real scrollback history, left AT THE LIVE
/// EDGE so a test can drive a production scroll path and watch the mode turn
/// on. `app_with_scrolled_back_pty` cannot be used for that, because it has
/// already entered the mode by the time it returns.
pub(crate) fn app_with_history_at_the_live_edge() -> App {
    let mut app = test_app(default_bindings());
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let args = vec![
        "-c".to_string(),
        "printf 'L%s\\n' 1 2 3 4 5 6 7 8 9 10 11 12; sleep 30".to_string(),
    ];
    let client = PtyClient::spawn("/bin/sh", &args, std::path::Path::new("."), 5, 40, 100)
        .expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.input_target = InputTarget::Agent;
    app.session_surface = SessionSurface::Agent;
    app.fullscreen_overlay = FullscreenOverlay::Agent;
    app.set_focused_pty_size((5, 40));
    install_mouse_layout(&mut app);

    // Wait on the fact the test depends on (real history), not on a sleep.
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        if app.part_snapshots.main.buf.scrollback_total > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        app.part_snapshots.main.buf.scrollback_total > 0,
        "PTY produced no scrollback within 2s"
    );
    assert!(
        !app.scroll_mode_active(),
        "test setup: the fixture must start at the live edge"
    );
    app
}

// The three tests below are the only ones that reach scroll mode through a
// REAL input path. Every other scroll-mode test enters it through
// `test_support::enter_scroll_mode`, which scrolls the provider and then
// calls `note_user_scroll` BY HAND. That helper re-implements the
// production sequence instead of invoking it, so the whole group was blind
// to the sequence going missing: deleting all three `note_user_scroll` call
// sites (in `scroll_pty`, `set_pty_scrollback_max` and the wheel handler)
// left the entire suite green. That deletion ships a mode that no key and
// no wheel can turn on, i.e. permanently off, and the user types invisibly
// into a pane that is not moving. Each test below drives ONE call site, so
// removing any one of them turns exactly one of these red.

/// Helper: an App focused on a live agent PTY in interactive mode, not
/// scrolled back, so forwarded input actually reaches the PTY.
/// Returns the app and the live PTY's key, which is the agent's SLOT TAB
/// id: every caller uses it to probe a pty-keyed map.
pub(crate) fn app_with_live_agent_pty() -> (App, String) {
    let mut app = test_app(default_bindings());
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let args = vec!["-c".to_string(), "sleep 5".to_string()];
    let client =
        PtyClient::spawn("sh", &args, std::path::Path::new("."), 24, 80, 100).expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.input_target = InputTarget::Agent;
    app.session_surface = SessionSurface::Agent;
    (app, slot_tab)
}

/// A live agent PTY shown in the MINIMIZED center pane with focus on it,
/// i.e. the `center_typeable` state. The child is the feedable `cat`
/// fixture (echo off), so whatever dux forwards is copied back into the
/// grid once a CR/LF flushes the canonical input line.
pub(crate) fn app_with_minimized_typeable_agent() -> App {
    let mut app = test_app(default_bindings());
    install_feedable_pty(&mut app);
    app.center_mode = CenterMode::Agent;
    app.focus = FocusPane::Center;
    app.input_target = InputTarget::None;
    app.fullscreen_overlay = FullscreenOverlay::None;
    app.set_focused_pty_size((24, 80));
    assert!(
        app.center_typeable(),
        "test setup: the fixture must be typeable or these tests prove nothing"
    );
    app
}

/// Block until some viewport row's text starts with `needle`, i.e. the
/// child echoed back what dux forwarded to its PTY.
pub(crate) fn wait_for_grid_row(app: &mut App, needle: &str) {
    wait_for_grid(app, needle, |rows| {
        rows.iter().any(|line| line.starts_with(needle))
    });
}

/// Block until the grid's non-empty rows, trimmed and joined with `\n`,
/// start with `needle`. A line feed `cat -v` passes through moves to the
/// next row instead of showing as `^J`, so this is how a test sees one.
pub(crate) fn wait_for_grid_rows(app: &mut App, needle: &str) {
    wait_for_grid(app, needle, |rows| rows.join("\n").starts_with(needle));
}

pub(crate) fn wait_for_grid(app: &mut App, needle: &str, found: impl Fn(&[String]) -> bool) {
    let mut shown = Vec::new();
    for _ in 0..200 {
        app.refresh_snapshot_buf();
        let mut rows: std::collections::BTreeMap<u16, String> = std::collections::BTreeMap::new();
        for cell in &app.part_snapshots.main.buf.cells {
            rows.entry(cell.row).or_default().push_str(&cell.symbol);
        }
        shown = rows
            .values()
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        if found(&shown) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child never echoed {needle:?} within 2s; the grid shows {shown:?}");
}

pub(crate) fn tap_center(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.handle_key(KeyEvent::new(code, mods))
        .expect("handle key");
}

/// The minimized typeable pane backed by a `cat -v` child that first
/// emits `prelude` (raw mode, echo off), so every forwarded byte is
/// copied back into the grid in caret notation. A READY sentinel after
/// the prelude marks both the prelude parsed and cat running.
pub(crate) fn app_with_minimized_typeable_caret_child(prelude: &str) -> App {
    app_with_minimized_typeable_echo_child(prelude, "cat -v")
}

/// The same fixture over an arbitrary echo command, so a test that needs a
/// visible Tab can ask for `cat -vt` (GNU and BSD alike).
pub(crate) fn app_with_minimized_typeable_echo_child(prelude: &str, echo_cmd: &str) -> App {
    let mut app = test_app(default_bindings());
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let cmd = format!("stty raw -echo; printf '{prelude}'; printf 'READY'; exec {echo_cmd}");
    let client = PtyClient::spawn(
        "/bin/sh",
        &["-c".to_string(), cmd],
        std::path::Path::new("."),
        24,
        80,
        1_000,
    )
    .expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.session_surface = SessionSurface::Agent;
    app.center_mode = CenterMode::Agent;
    app.focus = FocusPane::Center;
    app.input_target = InputTarget::None;
    app.fullscreen_overlay = FullscreenOverlay::None;
    app.set_focused_pty_size((24, 80));
    wait_for_grid_row(&mut app, "READY");
    assert!(
        app.center_typeable(),
        "test setup: the fixture must be typeable or these tests prove nothing"
    );
    app
}

pub(crate) fn press_through_the_terminal(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(code, mods)));
}

/// The caret fixture shown fullscreen, reading extended keys.
pub(crate) fn fullscreen_caret_app(prelude: &str, echo_cmd: &str) -> App {
    let mut app = app_with_minimized_typeable_echo_child(prelude, echo_cmd);
    app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
    app.input_target = InputTarget::Agent;
    app.fullscreen_overlay = FullscreenOverlay::Agent;
    app
}

/// Build an SGR mouse left-button-down sequence at 1-based (cx, cy).
pub(crate) fn sgr_mouse_down(cx: u16, cy: u16) -> Vec<u8> {
    format!("\x1b[<0;{cx};{cy}M").into_bytes()
}

pub(crate) fn pending_delete_state(app: &App) -> Option<(&str, bool)> {
    if let PromptState::EditMacros {
        pending_delete: Some(pending),
        ..
    } = &app.prompt
    {
        Some((pending.name.as_str(), pending.focus.is_confirm()))
    } else {
        None
    }
}

/// Helper: type printable characters one by one into the active prompt.
pub(crate) fn type_chars(app: &mut App, s: &str) {
    for c in s.chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
            .expect("type char");
    }
}

/// The live macro-edit state, or a panic naming what was open instead.
pub(crate) fn macro_edit(app: &App) -> &MacroEditState {
    match &app.prompt {
        PromptState::EditMacros {
            editing: Some(state),
            ..
        } => state,
        other => panic!("expected an open macro editor, got {other:?}"),
    }
}

pub(crate) fn macro_focus(app: &App) -> MacroEditFocus {
    macro_edit(app).focus
}

pub(crate) fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// A single-code key combination as the key event a user would produce.
pub(crate) fn press(combo: crokey::KeyCombination) -> KeyEvent {
    let crokey::OneToThree::One(code) = combo.codes else {
        panic!("test fixtures use single-code combinations only");
    };
    KeyEvent::new(code, combo.modifiers)
}

pub(crate) fn spawn_test_provider(worktree: &std::path::Path) -> PtyClient {
    PtyClient::spawn(
        "/bin/sh",
        &["-c".to_string(), "sleep 5".to_string()],
        worktree,
        24,
        80,
        1_000,
    )
    .expect("spawn test provider")
}

pub(crate) fn insert_extra_tab(app: &mut App, session_id: &str, tab_id: &str) {
    app.engine.agent_tabs.insert(
        TabId::new(tab_id),
        dux_core::model::AgentTab {
            id: tab_id.to_string(),
            session_id: session_id.to_string(),
            provider: dux_core::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        },
    );
}

pub(crate) fn name_new_agent_prompt_with_focus(app: &App, focus: NameNewAgentFocus) -> PromptState {
    PromptState::NameNewAgent {
        request: CreateAgentRequest::NewProject {
            project: app.engine.projects[0].clone(),
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        },
        input: TextInput::with_text("agent".to_string()),
        randomize_name: false,
        randomized_name: None,
        copy_changes: false,
        uncommitted_files: None,
        copy_start_warning: None,
        review_copy: None,
        focus,
    }
}

/// Fixture: the reference-first modal, as the palette command opens it.
pub(crate) fn reference_first_modal(app: &mut App, typed: &str) {
    app.prompt = PromptState::PullRequestInput {
        project: None,
        input: TextInput::with_text(typed.to_string()),
        focus: crate::app::PullRequestInputFocus::Input,
    };
}

/// A resolution answer carrying `matched` and nothing uninspected.
pub(crate) fn resolved(
    matched: Vec<dux_core::model::Project>,
) -> dux_core::pr_reference::ReferenceResolution {
    dux_core::pr_reference::ReferenceResolution {
        matches: matched,
        uninspected: Vec::new(),
    }
}

pub(crate) fn render_once(app: &mut App) {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| app.render(frame))
        .expect("render frame");
}

pub(crate) fn tap(app: &mut App, code: KeyCode) {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
        .expect("handle key");
}

pub(crate) fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        tap(app, KeyCode::Char(ch));
    }
}

pub(crate) fn begin_search(app: &mut App) {
    tap(app, KeyCode::Char('/'));
}

pub(crate) fn pick_project_app() -> App {
    let mut app = test_app(default_bindings());
    let base = app.engine.projects[0].clone();
    let mut extra = base.clone();
    extra.id = "project-2".to_string();
    extra.name = "beta-one".to_string();
    let mut extra2 = base.clone();
    extra2.id = "project-3".to_string();
    extra2.name = "beta-two".to_string();
    app.engine.projects.push(extra);
    app.engine.projects.push(extra2);
    app.open_project_chooser(ProjectChooserIntent::NewAgent);
    app
}

pub(crate) fn browse_projects_app() -> App {
    let mut app = test_app(default_bindings());
    app.prompt = PromptState::BrowseProjects {
        purpose: crate::app::BrowsePurpose::AddProject,
        current_dir: PathBuf::from("/tmp"),
        entries: ["alpha", "beta-one", "beta-two"]
            .iter()
            .map(|label| BrowserEntry {
                label: (*label).to_string(),
                path: PathBuf::from("/tmp").join(label),
                is_git_repo: false,
                is_parent: false,
            })
            .collect(),
        loading: false,
        selected: 0,
        filter: TextInput::new(),
        searching: false,
        editing_path: false,
        path_input: TextInput::new(),
        tab_completions: Vec::new(),
        tab_index: 0,
        project_chooser: crate::app::StandaloneProjectChooser::default(),
    };
    app
}

pub(crate) fn clear_text_field_key(app: &App) -> KeyEvent {
    press(
        app.bindings
            .first_key_reaching(Action::ClearTextField, |_| true)
            .expect("a clear-text-field binding"),
    )
}

pub(crate) fn send_key_event(
    app: &mut App,
    code: KeyCode,
    mods: KeyModifiers,
    kind: crossterm::event::KeyEventKind,
) {
    app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new_with_kind(
        code, mods, kind,
    )));
}

pub(crate) fn open_input_debugger(app: &mut App) {
    app.prompt = PromptState::DebugInput {
        lines: Vec::new(),
        scroll_offset: 0,
    };
}

pub(crate) fn debugger_rows(app: &App) -> Vec<String> {
    let PromptState::DebugInput { lines, .. } = &app.prompt else {
        panic!("expected the input debugger");
    };
    lines.iter().map(ToString::to_string).collect()
}

/// The names the status on the line carries as chips, panicking when it
/// carries none because it was flattened into a plain string.
pub(crate) fn status_chip_names(app: &App, context: &str) -> Vec<String> {
    let (_, _, status_text) = app
        .status
        .most_recent_tui_status()
        .unwrap_or_else(|| panic!("{context}: no status on the line"));
    let prose = status_text.prose().unwrap_or_else(|| {
        panic!(
            "{context}: status was built from a flattened string: {:?}",
            status_text.message()
        )
    });
    prose
        .segments()
        .iter()
        .filter_map(|segment| match segment {
            dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
            dux_core::prose::ProseSegment::Text(_) => None,
        })
        .collect()
}

/// The names a sentence carries as chips, in reading order; panics when it was
/// flattened into a plain string.
pub(crate) fn chips_of(text: &dux_core::status_text::StatusText) -> Vec<String> {
    text.segments()
        .unwrap_or_else(|| panic!("{:?} was built from a flattened string", text.message()))
        .iter()
        .filter_map(|segment| match segment {
            dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
            dux_core::prose::ProseSegment::Text(_) => None,
        })
        .collect()
}

/// The names the status saying `fragment` carries as chips, found among every
/// status the line holds (the queue shows only its front), panicking when none
/// says it or when the one that does was flattened into a plain string.
pub(crate) fn chips_of_status_saying(app: &App, fragment: &str) -> Vec<String> {
    let held = app.status.snapshot();
    let status = held
        .iter()
        .find(|status| status.message.contains(fragment))
        .unwrap_or_else(|| {
            let said: Vec<&str> = held.iter().map(|status| status.message.as_str()).collect();
            panic!("no status says {fragment:?}: {said:?}")
        });
    let segments = status
        .segments
        .as_deref()
        .unwrap_or_else(|| panic!("{:?} was built from a flattened string", status.message));
    segments
        .iter()
        .filter_map(|segment| match segment {
            dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
            dux_core::prose::ProseSegment::Text(_) => None,
        })
        .collect()
}

pub(crate) fn install_browser_overlay(app: &mut App, items: usize) {
    app.overlay_layout.active = OverlayMouseLayout::BrowseProjects {
        input: Some(Rect::new(15, 4, 70, 1)),
        list: Rect::new(15, 6, 70, 8),
        items,
        offset: 0,
        chooser: None,
    };
}

pub(crate) fn install_change_theme_overlay(app: &mut App, items: usize) {
    app.overlay_layout.active = OverlayMouseLayout::ChangeTheme {
        list: Rect::new(11, 9, 58, 10),
        items,
        offset: 0,
    };
}

/// The drawn text of the highlighted cells on one screen row.
pub(crate) fn highlighted_text(terminal: &ratatui::Terminal<TestBackend>, y: u16) -> String {
    let buffer = terminal.backend().buffer();
    let bg = Theme::default_dark().selection_bg;
    (buffer.area.left()..buffer.area.right())
        .filter(|x| buffer[(*x, y)].style().bg == Some(bg))
        .map(|x| buffer[(x, y)].symbol().to_string())
        .collect()
}

/// Screen rows carrying at least one cell painted with the theme's
/// selection background. Read from the drawn buffer, so it answers what the
/// user sees. Matching on the BACKGROUND rather than on the whole style is
/// deliberate: `Cell::set_style` PATCHES, so a highlighted PTY cell keeps
/// whatever the snapshot gave it and never compares equal to
/// `selection_style()` outright.
pub(crate) fn highlighted_rows(terminal: &ratatui::Terminal<TestBackend>) -> Vec<u16> {
    let buffer = terminal.backend().buffer();
    let bg = Theme::default_dark().selection_bg;
    let mut rows: Vec<u16> = Vec::new();
    for y in buffer.area.top()..buffer.area.bottom() {
        for x in buffer.area.left()..buffer.area.right() {
            if buffer[(x, y)].style().bg == Some(bg) {
                rows.push(y);
                break;
            }
        }
    }
    rows
}

/// Flatten a rendered line back to plain text so a test can assert on what
/// the user reads rather than on how it was split into spans.
pub(crate) fn line_text(line: &ratatui::text::Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// Wheel-up over the PTY pane in interactive mode, as the host sends it
/// (SGR button 64), landing inside the installed `focused_term` rect.
pub(crate) const WHEEL_UP_IN_PANE: &[u8] = b"\x1b[<64;30;5M";

/// Every focus stop, in forward order.
pub(crate) const MACRO_FOCUS_ORDER: [MacroEditFocus; 5] = [
    MacroEditFocus::Name,
    MacroEditFocus::Text,
    MacroEditFocus::Surface,
    MacroEditFocus::Cancel,
    MacroEditFocus::Save,
];

/// A live `cat -v` child under the session-slot tab that first runs the
/// given printf payload (e.g. a DECSET), with the center pane focused,
/// windowed, and typeable.
pub(crate) fn typeable_app_with_paste_child(decsets: &str) -> crate::app::App {
    let mut app = test_app(default_bindings());
    let slot_tab = app.engine.sessions[0].slot_tab_id().to_string();
    let cmd = format!("stty raw -echo; printf '{decsets}'; exec cat -v");
    let client = PtyClient::spawn(
        "/bin/sh",
        &["-c".to_string(), cmd],
        std::path::Path::new("."),
        5,
        80,
        100,
    )
    .expect("spawn pty");
    app.engine
        .providers
        .insert(TabId::new(slot_tab.clone()), client);
    app.selected_left = 1;
    app.focus = FocusPane::Center;
    app.center_mode = CenterMode::Agent;
    app.session_surface = crate::model::SessionSurface::Agent;
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert!(app.center_typeable(), "fixture must start typeable");
    app
}

pub(crate) fn paste_child_grid(app: &crate::app::App) -> String {
    app.selected_terminal_surface_client()
        .expect("provider")
        .snapshot()
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect()
}

pub(crate) fn wait_for_paste_echo(app: &crate::app::App, needle: &str) -> String {
    let mut rendered = String::new();
    for _ in 0..400 {
        rendered = paste_child_grid(app);
        if rendered.contains(needle) {
            return rendered;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the child never echoed {needle:?}; grid was: {rendered:?}");
}

pub(crate) fn install_pick_editor_overlay(app: &mut App, items: usize) {
    app.overlay_layout.active = OverlayMouseLayout::PickEditor {
        list: Rect::new(19, 8, 62, 6),
        items,
        offset: 0,
    };
}

/// The kill-running dialog showing only the fixture agent's runtime, with
/// `focus` where it opens.
pub(crate) fn kill_running_prompt(focus: KillRunningFocus) -> PromptState {
    PromptState::KillRunning(KillRunningPrompt {
        runtimes: vec![sample_runtime(
            RuntimeTargetId::Agent("session-1".to_string()),
            KillableRuntimeKind::Agent,
            "Codex",
            "on agent \"agent-branch\" under project \"demo\"",
        )],
        list: SearchableList::new(),
        selected_ids: std::collections::HashSet::new(),
        focus,
    })
}

pub(crate) fn confirm_kill_running_prompt() -> ConfirmKillRunningPrompt {
    let runtime_id = RuntimeTargetId::Agent("session-1".to_string());
    ConfirmKillRunningPrompt {
        attached: Vec::new(),
        previous: KillRunningPrompt {
            runtimes: vec![sample_runtime(
                runtime_id.clone(),
                KillableRuntimeKind::Agent,
                "agent-branch",
                "demo / codex / agent-branch",
            )],
            list: SearchableList::new(),
            selected_ids: std::iter::once(runtime_id.clone()).collect(),
            focus: KillRunningFocus::Footer(KillRunningFooterAction::Selected),
        },
        action: KillRunningAction::Selected,
        target_ids: vec![runtime_id],
        focus: ConfirmFocus::Confirm,
    }
}

/// The words inside the topmost modal's border ring, joined across the rows
/// the prose wraps to, so a test can look for a sentence it says.
pub(crate) fn modal_words(app: &App, buf: &ratatui::buffer::Buffer) -> String {
    let modal = app.overlay_layout.frame.get().expect("modal");
    (modal.y + 1..modal.bottom().saturating_sub(1))
        .flat_map(|y| {
            let row: String = (modal.x + 1..modal.right().saturating_sub(1))
                .map(|x| buf[(x, y)].symbol())
                .collect();
            row.split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The text of each run of cells inside `area` that is drawn in the colours of
/// `chip`, a name chip's style, without the chip's padding, left to right and
/// top to bottom.
pub(crate) fn chips_drawn_in(
    buf: &ratatui::buffer::Buffer,
    area: ratatui::layout::Rect,
    chip: ratatui::style::Style,
) -> Vec<String> {
    let mut chips = Vec::new();
    for y in area.y..area.bottom() {
        let mut run = String::new();
        for x in area.x..area.right() {
            let cell = &buf[(x, y)];
            if Some(cell.fg) == chip.fg && Some(cell.bg) == chip.bg {
                run.push_str(cell.symbol());
            } else if !run.is_empty() {
                chips.push(std::mem::take(&mut run).trim().to_string());
            }
        }
        if !run.is_empty() {
            chips.push(run.trim().to_string());
        }
    }
    chips
}

/// Every quotation mark drawn inside `area`, as the row text it sits in.
pub(crate) fn quotes_drawn_in(
    buf: &ratatui::buffer::Buffer,
    area: ratatui::layout::Rect,
) -> Vec<String> {
    (area.y..area.bottom())
        .map(|y| {
            (area.x..area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .filter(|row| row.contains('"'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "timed out waiting for a condition that never holds")]
    fn drain_until_panics_naming_what_it_waited_for_on_timeout() {
        let mut app = test_app(default_bindings());
        drain_until_with_timeout(
            &mut app,
            "a condition that never holds",
            std::time::Duration::from_millis(20),
            |_| false,
        );
    }
}
