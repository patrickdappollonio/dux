//! The headless `Engine`: the single owner of dux's domain state AND of the
//! domain operations and background workers that move it. Both surfaces drive
//! the same engine, so neither owns a rule the other has to re-derive: the TUI
//! embeds it and calls it directly, and the web server reaches it through its
//! engine actor.

mod admission;
mod attachment_guard;
mod clone;
pub mod command;
mod companion;
pub mod config_saver;
#[doc(hidden)]
pub mod destructive_guard;
mod events;
mod folder_removal;
mod followup;
mod in_flight;
mod lifecycle;
mod pending_removals;
mod pr_sync_control;
mod project_base;
mod providers_save;
pub(crate) mod pull_requests;
mod reload_origin;
pub(crate) mod removal;
mod rename;
mod resume_fallback;
pub mod row_guard;
mod spawn_worker;
pub use clone::CloneAskedBy;
pub use reload_origin::{ReloadOrigin, ReloadSlot};
#[cfg(any(test, feature = "test-support"))]
pub use spawn_worker::fail_next_worker_spawn;
pub mod status_op;

#[cfg(test)]
mod classic_keys_tests;
#[cfg(test)]
mod clean_quit_removal_tests;
#[cfg(test)]
mod discard_deleted_tracked_file_tests;
#[cfg(test)]
mod dormant_worktree_removal_tests;
#[cfg(test)]
mod folder_removal_tests;
#[cfg(test)]
mod guarded_switch_link_tests;
#[cfg(test)]
mod leaderless_job_removal_tests;
#[cfg(test)]
mod link_hold_and_claim_tests;
#[cfg(test)]
mod link_recorded_folder_removal_tests;
#[cfg(test)]
mod missing_provider_tests;
#[cfg(test)]
mod nested_folder_removal_tests;
#[cfg(test)]
mod project_added_during_delete_tests;
#[cfg(test)]
mod pull_guard_tests;
#[cfg(test)]
mod recursing_switch_tests;
#[cfg(test)]
mod removal_coordination_tests;
#[cfg(test)]
mod removal_project_and_registry_tests;
#[cfg(test)]
mod restore_file_over_held_path_tests;
#[cfg(test)]
mod resumed_removal_session_tests;
#[cfg(test)]
mod shell_in_worktree_and_link_tests;
#[cfg(test)]
mod switch_link_to_other_project_tests;
#[cfg(test)]
mod switch_overwrite_tests;
#[cfg(test)]
mod switch_removal_tests;
#[cfg(test)]
mod switch_tracked_link_tests;
#[cfg(test)]
mod terminal_in_worktree_removal_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod worktree_removal_race_tests;

pub use crate::destructive::DestructiveCheck;
pub use admission::Admission;
pub use attachment_guard::{Attached, Reservation};
pub use command::{COMMIT_EMPTY_MESSAGE, COMMIT_NOTHING_STAGED, Command};
pub use config_saver::{ConfigSurface, NoopConfigSurface, ReloadCompletionGuard};
pub use events::{
    AgentLaunchFailedOutcome, AgentLaunchReadyOutcome, AgentLaunchReadyView,
    BeginDeleteSessionOutcome, BeginDeleteSessionView, BranchDeleteInputs, DeleteTerminalView,
    DetachedSession, DispatchAgentLaunchView, EventReaction, FinishDeleteSessionOutcome,
    FinishDeleteSessionView, ProjectPersistenceOutcome, ProjectPersistenceView, RemovedBranches,
    StatusUpdate, WorktreeOnDelete, WorktreeRemoval, survivors_kept_worktree_message,
};
pub use events::{FolderFate, FolderOnDelete};
pub(crate) use events::{
    RemovalCoordinationInputs, cwd_keeps, end_agent_processes_before_removal, occupant_after_wait,
    perform_deferred_removal, remove_after_last_look, standalone_processes_keep,
    wait_then_last_look,
};
pub use folder_removal::program_working_in;
pub use followup::{FollowupOwner, WebFollowupOps, WebFollowupOpsView, owner_of_reaction};
pub use in_flight::{
    BranchRenameDispatch, BranchRenamePlan, BranchRenameRejection, InFlightKey, InFlightSet,
    ProjectFolderAction, RenameExpectation,
};
pub use lifecycle::{
    ClosedTabExit, DeferredWorktreeRemoval, DetachSessionOutcome, ForceDetachOutcome,
    GroupWorktreeRemoval, PendingDetach, PendingTabRestart, PrunedPty, PrunedPtyKind, PtyGone,
    PtyGoneNotice, RAPID_EXIT_WINDOW, ReapedTerminations, RecreateRestartSweep, RemovalProcesses,
    RunUse, ShutdownReport, TabExit, TabsAfterRecreate, TerminatingOwner, TerminatingPty,
    agent_exit_with_companion_notice, clean_exit_closes_tab_row, closed_tab_exit_notice,
    closed_terminal_notice, closed_terminal_row_notice, detach_busy_message, detach_clean_final,
    detach_confirm_body, detach_confirm_prose, detach_forced_final, detach_not_running_message,
    detach_status_key, detached_agent_notice, format_shutdown_result, format_shutdown_start,
};
pub(crate) use pending_removals::{
    OccupancyFacts, Occupant, StoppingProcesses, is_symlink, link_occupant_in, occupant_in,
    stored_occupant,
};
pub use pending_removals::{created_folder_occupant, recorded_at_or_through_link};
pub use pr_sync_control::PrSyncControl;
pub use pull_requests::UNKNOWN_PULL_REQUEST_MARKER;
pub use removal::{
    ProjectDeletionOutcome, RemovalCoordination, StartupRerunClaim, project_deletion_final,
    removal_waiting_message,
};
pub use rename::{BranchPushed, BranchRename, branch_rename_refusal, rename_branch_note_prose};
pub use resume_fallback::ResumeFallbackOutcome;
pub use row_guard::{DrivenFolders, Reach, RowChange, RowDriven, row_change};
pub use spawn_worker::{
    BackgroundSpawn, BackgroundWorkerSpec, CommandWorkerSpec, LoopControl, LoopWorkerSpec,
    format_panic_payload,
};
pub use status_op::{Final, HandlerStatusOp, ResolvedFinal, StatusOp, status_op};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::Utc;

use crate::config::{Config, DuxPaths, ProjectConfig};
use crate::config_queue::{ConfigWriteQueue, QuiesceGuard};
use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::lockfile::SingleInstanceLock;
use crate::model::{
    AgentSession, AgentTab, ChangedFile, CompanionTerminal, GhStatus, Project, ProviderKind,
    SessionStatus,
};
use crate::pty::{ProgressReport, PtyClient};
use crate::status_text;
use crate::status_text::StatusText;
use crate::storage::SessionStore;
use crate::worker::{
    BranchSyncEntry, PrSyncEntry, ProjectPersistenceAction, ResourceKind, ResourceTarget,
    WorkerEvent,
};

/// Engine-side state of the `gh` host probe.
///
/// It lives on the engine and is passed EXPLICITLY to the things that need it,
/// rather than being a process-global any code can reach into, which is how the
/// name-based heuristic it replaces ended up duplicated.
#[derive(Clone, Debug)]
pub struct GhProbeState {
    /// Which hosts dux may name when it calls `gh`. Starts denying everything:
    /// before any probe completes no host qualifies and the GitHub features are
    /// off. Replaced atomically on a decisive result, so it is last-known-good
    /// rather than immutable for the process lifetime.
    ///
    /// Shared, because the pull-request poller is long-lived and outlives any
    /// number of probes: it snapshots this once per cycle so a re-probe reaches
    /// it, rather than being handed a copy at spawn time that could only ever
    /// be as good as the answer dux held when the poller started. Read through
    /// [`Engine::github_host_policy`]; the lock is never held across a `gh`
    /// call.
    pub policy: Arc<Mutex<crate::gh::GithubHostPolicy>>,
    /// Each qualifying host's git protocol, kept beside the policy and adopted
    /// and cleared with it. Read through [`Engine::github_git_protocols`].
    pub protocols: Arc<Mutex<std::collections::BTreeMap<String, crate::gh::GitProtocol>>>,
    /// Monotonic stamp for ordering overlapping probes. Bumped before each
    /// spawn; a result carrying an older stamp is discarded.
    pub generation: u64,
    /// The program the probe runs. `gh` in production; a test points it at a
    /// stand-in so the wiring can be exercised without a network call.
    pub program: std::ffi::OsString,
    /// When the most recent probe was SPAWNED, which is what the periodic
    /// re-check counts from. Stamped at spawn rather than at completion so a
    /// probe that is still running cannot be joined by a second one every tick,
    /// and it is wall-clock elapsed time.
    /// `None` until the first probe, which the surfaces spawn at startup.
    pub(crate) last_probe_at: Option<Instant>,
    /// Set when the probe now in flight was asked for BY THE USER, so its
    /// outcome is reported even when nothing changed. A scheduled re-check that
    /// answers the same as last time says nothing; a re-check somebody pressed
    /// a button for has to answer.
    pub announce_outcome: bool,
}

impl Default for GhProbeState {
    fn default() -> Self {
        Self {
            policy: Arc::new(Mutex::new(crate::gh::GithubHostPolicy::DenyAll)),
            protocols: Arc::new(Mutex::new(std::collections::BTreeMap::default())),
            generation: 0,
            program: std::ffi::OsString::from("gh"),
            last_probe_at: None,
            announce_outcome: false,
        }
    }
}

/// What ONE live tab's process launched with, as far as a dropped file's path
/// is concerned. Held per tab in [`Engine::launched_drop_paste`] and projected
/// into [`crate::viewmodel::AgentTabView::drop_paste`].
///
/// The two fields travel together and are resolved together, because they answer
/// to the same question (which CLI is on the other end of this paste) and each is
/// wrong when taken from a different source: reading the form off a live process
/// while reading the length limit off current config would describe a CLI that is
/// not running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchedDropPaste {
    /// The provider NAME the tab launched as. Diagnostic only and deliberately
    /// NOT published: the browser already knows which tab a pane is showing, and
    /// the name would only invite folding these entries back onto a provider key,
    /// which is the collapse this map exists to avoid.
    pub provider: String,
    /// The form the path takes when pasted.
    pub form: crate::config::WebDragDropPaste,
    /// The FILE NAME of the command that was spawned, which is the only thing
    /// that identifies WHICH CLI is receiving the paste (see
    /// [`crate::config::ProviderCommandConfig::command_file_name`]). The
    /// provider's block name does not: it is free text.
    pub command_name: String,
}

/// The coalescing queue behind [`Engine::spawn_changed_files_refresh`].
///
/// One changed-files read is a full git sweep over a worktree, and a surface
/// asks for one on every selection move. Without coalescing, holding a movement
/// key down spawns a thread and a sweep per keypress and drops every answer but
/// the last as stale on arrival.
///
/// The queue therefore keeps at most one worker alive and at most one queued
/// request, and a new request replaces the queued one, because the newest
/// worktree is the one the user is looking at. The pending slot and the running
/// flag live under the same lock, which closes the gap between a worker deciding
/// it has nothing left to do and a requester seeing it still marked running.
#[derive(Debug, Default)]
pub struct ChangedFilesRefreshQueue {
    pending: Option<PathBuf>,
    running: bool,
    /// The number the next read gets as it starts. The refresh worker and the
    /// poller read on threads of their own, so their answers can land in
    /// either order; a read that started later saw the newer tree.
    next_read: u64,
    /// The newest read whose lists were applied.
    newest_applied: Option<u64>,
}

impl ChangedFilesRefreshQueue {
    /// Number a read that is starting now.
    pub(crate) fn start_read(&mut self) -> u64 {
        let read = self.next_read;
        self.next_read += 1;
        read
    }

    /// Whether the read numbered `read` may replace the lists: no read that
    /// started after it has been applied. Applying it records it.
    pub(crate) fn admit_read(&mut self, read: u64) -> bool {
        if self.newest_applied.is_some_and(|newest| newest > read) {
            return false;
        }
        self.newest_applied = Some(read);
        true
    }

    /// Queue a read of `worktree`, replacing any read that has not started yet.
    /// Answers whether the caller has to spawn the reader (no reader running).
    pub fn request(&mut self, worktree: PathBuf) -> bool {
        self.pending = Some(worktree);
        if self.running {
            return false;
        }
        self.running = true;
        true
    }

    /// The next worktree to read. `None` means nothing is queued, and clears
    /// the running flag so the reader can exit and the next requester spawns a
    /// fresh one.
    pub(crate) fn next_request(&mut self) -> Option<PathBuf> {
        let next = self.pending.take();
        if next.is_none() {
            self.running = false;
        }
        next
    }

    /// Give up the reader slot without reading: the thread never started, or
    /// the app is shutting down. Anything queued is dropped with it.
    pub fn abandon(&mut self) {
        self.pending = None;
        self.running = false;
    }
}

/// The longest the changed-files poller will wait between sweeps, whatever the
/// previous sweep cost. One pathological read must not park the panel for
/// minutes.
pub(crate) const CHANGED_FILES_POLL_MAX_DELAY: Duration = Duration::from_secs(60);

/// How long the changed-files poller waits before its next sweep: the plain
/// interval on any repository that answers faster than that, and otherwise the
/// length of the sweep just finished, capped.
pub(crate) fn changed_files_poll_delay(interval: Duration, last_sweep: Duration) -> Duration {
    interval.max(last_sweep.min(CHANGED_FILES_POLL_MAX_DELAY))
}

/// The warning for input a pty's full write queue dropped; `what` is
/// "the agent " or "the terminal ", followed by its name.
fn dropped_input_status(pty_id: &str, what: &str, name: &str) -> StatusUpdate {
    // Not sticky: the program that stopped reading is still on screen, so the
    // person can see where to look.
    StatusUpdate::keyed(
        format!("pty-input-dropped:{pty_id}"),
        crate::statusline::StatusTone::Warning,
        status_text![
            "Some input sent to ",
            what,
            q(name),
            " was dropped: it stopped reading its input and dux could hold no more for it. \
             Once it responds again, check what it received and send anything missing again; \
             if it stays stuck, stop and restart it."
        ],
    )
}

/// Take the changed-files queue lock, recovering from poisoning. A panic while
/// the lock is held would otherwise stop every future refresh for the life of
/// the process, and the guarded state is two plain fields that no panic can
/// leave half-written.
fn lock_changed_files_queue(
    queue: &Mutex<ChangedFilesRefreshQueue>,
) -> std::sync::MutexGuard<'_, ChangedFilesRefreshQueue> {
    queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The worktree a changed-files watch is on, recovering from poisoning: the
/// guarded value is one plain path a panic cannot leave half-written, and
/// reading a poisoned watch as "nothing watched" would drop every answer about
/// the worktree that is in fact still on screen.
fn watched_worktree_of(watch: &Mutex<Option<PathBuf>>) -> Option<PathBuf> {
    watch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// A reload's project list: the one its worker built, and the engine's as it
/// stood when the reload started, so a change that landed in between is never
/// undone by adopting the worker's.
#[derive(Debug)]
pub struct ReloadProjects {
    /// The engine's projects when the reload started.
    pub at_start: Vec<Project>,
    /// The list the worker built and saved, once it has answered.
    pub built: Option<Vec<Project>>,
}

/// Whether two project lists agree on everything a reload decides: which
/// projects there are, in which order, and what each says that is saved (its
/// name, path, provider, base, auto-reopen, startup command and environment).
/// What dux learns about a checkout as it runs (its branch, its status,
/// whether the folder is there) is not a reload's.
fn same_reload_owned_projects(a: &[Project], b: &[Project]) -> bool {
    let owned = |p: &Project| {
        (
            p.id.clone(),
            p.name.clone(),
            p.path.clone(),
            p.explicit_default_provider.clone(),
            p.leading_branch.clone(),
            p.auto_reopen_agents,
            p.startup_command.clone(),
            p.env.clone(),
        )
    };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| owned(a) == owned(b))
}

/// How long an exiting process waits for the focused-tab writes still
/// queued: each is one small update, so this only matters when the session
/// database is held by another writer.
pub const FOCUSED_TAB_FLUSH_BOUND: Duration = Duration::from_secs(2);

/// The lane the focused-tab writes to `db_path` share, so they land in order.
/// The path never exists, and no worktree records it, so it is its own key as
/// given.
fn focused_tab_lane(db_path: &Path) -> PathBuf {
    db_path.with_extension("focused-tab")
}

/// The lane every project change the project-persistence worker saves to
/// `db_path` waits in, so the changes land in the order they were asked for
/// and their completions are drained in that same order: memory and
/// `config.toml`, mirrored from the completions, can never end on an older
/// change than the database holds. The path never exists, and no worktree
/// records it, so it is its own key as given.
pub(crate) fn project_persistence_lane(db_path: &Path) -> PathBuf {
    db_path.with_extension("project-persistence")
}

/// See [`Engine::serve_memory`].
pub(crate) type ServeMemory = Arc<std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>>>;

/// Status key for load/reload missing-provider warnings so one combined notice
/// survives unwatched web boot and clears once every reference is resolved.
pub const MISSING_PROVIDERS_STATUS_KEY: &str = "missing-providers";

/// The keyed warning naming every finding, or `None` when nothing is missing.
fn missing_provider_warning(mut findings: Vec<MissingProviderFinding>) -> Option<StatusUpdate> {
    let notice = match findings.pop()? {
        only if findings.is_empty() => only.full_notice,
        last => crate::provider::missing_providers_summary_notice(
            findings
                .into_iter()
                .chain(std::iter::once(last))
                .map(|f| f.short_clause)
                .collect(),
        ),
    };
    Some(StatusUpdate::warning(notice).with_key(MISSING_PROVIDERS_STATUS_KEY))
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MissingProviderTarget {
    Default,
    Project(String),
    Agent(String),
    Tab(TabId),
}

/// The settings a live tab's process was started with.
#[derive(Clone, Debug)]
pub struct PinnedProviderConfig {
    /// The provider's settings at launch.
    pub config: crate::config::ProviderCommandConfig,
    /// Whether the provider the process runs has since been removed, so the
    /// name it runs under no longer means it (a deletion, or another provider
    /// renamed onto that name). Its next start follows the tab's own provider.
    pub retired: bool,
}

/// What the one missing-provider warning names now: each target with the
/// provider it is missing and the one used instead.
#[derive(Clone, Debug, Default)]
pub struct MissingProviderWarnings {
    shown: HashSet<(MissingProviderTarget, String, String)>,
}

struct MissingProviderFinding {
    target: MissingProviderTarget,
    missing: String,
    fallback: String,
    full_notice: StatusText,
    short_clause: StatusText,
    already_logged: bool,
}

/// The workspace's state and the one place every change to it is made, shared
/// by both surfaces.
pub struct Engine {
    /// The running config.
    pub config: Config,
    /// Where dux keeps its files.
    pub paths: DuxPaths,
    /// The session database.
    pub session_store: SessionStore,
    /// The workspace's projects.
    pub projects: Vec<Project>,
    /// The workspace's agents, in sidebar order.
    pub sessions: Vec<AgentSession>,
    /// The watched worktree's staged files.
    pub staged_files: Vec<ChangedFile>,
    /// The watched worktree's unstaged files.
    pub unstaged_files: Vec<ChangedFile>,
    /// Moves every time new lists are assigned through
    /// [`Engine::set_changed_files`], so a surface caching something derived
    /// from them (the terminal UI's row layout) can tell a new read from the
    /// one it built from without comparing the lists.
    pub changed_files_revision: u64,
    /// How many terminals have been opened, which numbers the next one's id
    /// (`term-N`) and its default drag order. The default NAME is numbered per
    /// owner instead, by `Engine::default_terminal_label`.
    pub terminal_counter: usize,
    /// Whether the GitHub integration is on.
    pub github_integration_enabled: bool,
    /// This process's hold on `dux.lock`, which also owns the control socket.
    pub single_instance_lock: SingleInstanceLock,
    /// Which surface currently owns this engine. Decides how a `terminal_identity`
    /// of `auto` resolves (mirror on the TUI, ghostty on the headless server). The
    /// in-process TUI to server flip flips this to `WebHeadless` before serving so
    /// agents launched under the server get the headless identity; PTYs already
    /// running keep their spawn-time env until they are relaunched.
    pub surface_kind: crate::term_identity::SurfaceKind,
    /// Snapshot of the identity-relevant environment dux inherited, taken once at
    /// construction so [`Engine::resolved_identity`] stays a pure function of it.
    pub host_env: crate::term_identity::HostEnvProbe,
    /// The resource monitor's sampler. It must outlive a single sample: sysinfo
    /// derives per-process CPU from the delta between two refreshes, so a
    /// collector rebuilt per sample reports 0% forever (see
    /// [`crate::resource_stats`]). `spawn_resource_stats_worker` spawns a thread
    /// per sample, hence the `Arc<Mutex<_>>`. The worker locks it for the walk,
    /// and the in-flight guard already serialises those samples.
    pub resource_collector: Arc<Mutex<crate::resource_stats::ResourceCollector>>,

    /// Where workers send their events.
    pub worker_tx: Sender<WorkerEvent>,
    /// Where the engine reads worker events from.
    pub worker_rx: Receiver<WorkerEvent>,
    /// The single ordered, off-thread, atomic config writer for this process.
    /// Every config-mutating handler writes through this, so saves never block
    /// the engine thread and never race each other. Its `Drop` sends an explicit
    /// `Shutdown` that the writer obeys even while paused, so a `QuiesceGuard`
    /// in `reload_guard` can outlive it without deadlocking.
    pub config_writer: ConfigWriteQueue,
    /// Front-end-specific config concerns the Engine cannot own itself: reload
    /// (validation + project-sync) and recover rendering. The TUI plugs in a
    /// `RuntimeBindings`-aware impl; the web a plain one.
    pub surface: Box<dyn ConfigSurface>,
    /// True while a `ReloadConfig` barrier is open (between `ReloadConfig`
    /// dispatch and the `ConfigReloadReady` it produces). While set, incoming
    /// config-mutating commands are deferred (see `deferred_commands`) so they
    /// re-apply against the reloaded config instead of racing it. Constructed as
    /// `false`; only the engine's reload handlers mutate it.
    pub reloading: bool,
    /// Config-mutating commands that arrived while `reloading` was set. Drained
    /// (re-applied) when the reload completes. Constructed empty.
    pub deferred_commands: Vec<Command>,
    /// The operation record each of `deferred_commands` was dispatched under,
    /// position for position; it finishes when the drain runs the change.
    pub deferred_operations: Vec<Option<String>>,
    /// Who asked for each of `deferred_commands`, so the attachment guard judges
    /// a deferred change as theirs when it runs.
    pub deferred_policies: Vec<Option<crate::attachments::Policy>>,
    /// How many commands [`Engine::apply`] has taken since the engine was built.
    ///
    /// Read, never interpreted: the only consumer compares it against the value
    /// it saw last time to answer "did this surface change anything?". That
    /// question exists because the web layer's spine gate is driven by mutations
    /// IT can see, and the terminal UI applies commands straight to the engine
    /// through channels the web layer never observes. Counting centrally here is
    /// what lets a single call site answer for all of the TUI's apply sites at
    /// once, instead of each of them remembering to announce itself.
    ///
    /// Wraps rather than saturating, because a difference is all anyone asks for.
    pub command_applies: u64,
    /// Holds the config-writer quiesce barrier open for the lifetime of a
    /// reload. Dropped (resuming the writer) when `ConfigReloadReady` lands.
    /// Constructed as `None`.
    pub reload_guard: Option<QuiesceGuard>,
    /// Who asked for the reloads running and deferred, so one dux asked for
    /// after its own write is not announced.
    pub reload_origin: ReloadOrigin,
    /// The project list a reload's worker built off the engine thread, with
    /// the list as it stood when that reload started, until the apply of its
    /// config takes it.
    pub reloaded_projects: Option<ReloadProjects>,
    /// Each live agent tab's provider terminal, by tab id.
    pub providers: HashMap<TabId, PtyClient>,
    /// When a provider swap happens while the agent's PTY is still running,
    /// the currently-spawned provider is pinned here so UI labels keep
    /// showing what's actually running until the user exits and relaunches
    /// the agent. Cleared whenever the PTY is torn down.
    pub running_provider_pins: HashMap<TabId, ProviderKind>,
    /// The provider settings each live tab's process was started with, so an
    /// edit, rename or deletion of its provider reaches it only at its next
    /// start. Retired with the process, through `clear_tab_runtime`.
    pub pinned_provider_configs: HashMap<TabId, PinnedProviderConfig>,
    /// Already-warned missing-provider references, keyed by target and
    /// `(missing, fallback)` pair so reloads speak only when something changes.
    pub missing_provider_warnings: MissingProviderWarnings,
    /// What each LIVE tab's process launched with, as far as a dropped file's
    /// path is concerned: the paste FORM and the COMMAND that identifies the CLI
    /// receiving it. Keyed by tab id.
    ///
    /// Keyed by tab, not by provider name, because a provider name cannot carry
    /// the answer: launch a tab, edit that provider's `web_dragdrop_paste`,
    /// launch another, and both live processes report the same name while each
    /// needs the form it started with. Published per tab in
    /// [`crate::viewmodel::AgentTabView::drop_paste`] and resolved from the
    /// pane's own tab, so the launched profile wins for a live tab and a config
    /// edit takes effect on that tab's next launch.
    ///
    /// It also covers a `[providers.<name>]` block renamed or deleted while a
    /// tab still runs that provider. The tab keeps reporting the name it
    /// launched as, so looking that name up in the configured map would find
    /// nothing and fall back to `bare`, changing how a dropped path is quoted
    /// under a running agent that never changed. The profile retires with the
    /// process, through `clear_tab_runtime`.
    ///
    /// Refusing the rename instead is not an option: `config.toml` is a file the
    /// user edits in their own editor and dux reloads, so there is no point at
    /// which a refusal could be delivered.
    pub launched_drop_paste: HashMap<TabId, LaunchedDropPaste>,
    /// Every open terminal, by terminal id.
    pub companion_terminals: HashMap<String, CompanionTerminal>,
    /// The rows of the agents list that project and standalone terminals make,
    /// each holding its terminals as tabs.
    pub terminal_rows: crate::model::TerminalRows,
    /// Persisted **extra tabs** (secondary provider tabs), keyed by tab id with
    /// the owning `session_id` carried in the value (mirrors `companion_terminals`
    /// so ownership resolves O(1) with no side index). The session-slot tab has no entry:
    /// it is reached through the session's stored pointer (see `AgentSession::slot_tab_id`). Seeded
    /// from `session_store.load_extra_agent_tabs()` at construction.
    pub agent_tabs: HashMap<TabId, AgentTab>,
    /// Each agent's slot tab position, by session id. The slot tab has no entry
    /// in `agent_tabs`, so its place in the strip is kept here beside the
    /// extras'. An agent with no entry has its slot tab first, which is where a
    /// new agent's strip starts. Seeded from
    /// `session_store.load_slot_tab_positions()` at construction.
    pub slot_tab_positions: HashMap<String, i64>,
    /// When each agent's slot tab was created (milliseconds since the epoch), by
    /// session id, where that differs from the agent's own creation: a tab
    /// promoted into the slot keeps the age it had. Absent means the agent's own
    /// `created_at`. Seeded from `session_store.load_slot_tab_created_ms()`.
    pub slot_tab_created_ms: HashMap<String, i64>,
    /// Agent/terminal PTYs that have been `SIGTERMed` on an individual delete or
    /// close and are being given a grace period to exit before they are
    /// force-killed (SIGKILL): the non-blocking, per-PTY analogue of
    /// `shutdown_ptys`. They live here (not dropped from their maps) because
    /// `PtyClient::drop` hard-kills; `reap_terminating_ptys`, called each engine
    /// tick on both surfaces, drops them once they exit or their deadline passes.
    pub terminating_ptys: Vec<TerminatingPty>,
    /// Every process session started for each agent (tab and terminal PTYs,
    /// startup commands), so a worktree removal can end what they left
    /// running. See [`crate::process_sessions::AgentProcessRegistry`].
    pub process_registry: crate::process_sessions::AgentProcessRegistry,
    /// The worktree-removal workers dispatched so far, so a quit can wait for
    /// the ones still running instead of exiting under them. Finished handles
    /// are dropped at each dispatch.
    pub removal_workers: Vec<std::thread::JoinHandle<()>>,
    /// Deferred worktree removals from multi-tab deletes, each waiting for a
    /// whole session's tab PTYs to reap before firing (see
    /// [`GroupWorktreeRemoval`]). `reap_terminating_ptys` drains these as their
    /// members reap.
    pub pending_group_removals: Vec<lifecycle::GroupWorktreeRemoval>,
    /// Folders dux created for deleted standalone agents, each waiting for the
    /// agent's processes to reap before it is deleted (see
    /// [`folder_removal::GroupFolderRemoval`]).
    pub pending_folder_removals: Vec<folder_removal::GroupFolderRemoval>,
    /// In-flight detach requests, each waiting for every tab of one agent to
    /// reap before its one outcome sentence is emitted (see
    /// [`PendingDetach`]). `reap_terminating_ptys` drains these as their members
    /// reap, the same way it drains `pending_group_removals`.
    pub pending_detachments: Vec<lifecycle::PendingDetach>,
    /// Tabs a recreate is restarting, each set waiting for every one of its old
    /// processes to reap before any starts again (see [`PendingTabRestart`]).
    /// `reap_terminating_ptys` drains the waits; `sweep_recreate_restarts`
    /// starts the tabs.
    pub pending_tab_restarts: Vec<lifecycle::PendingTabRestart>,
    /// Project changes handed to the project-persistence worker whose
    /// completion has not been applied yet.
    pub project_writes_in_flight: usize,
    /// Agents whose branch drifted onto a branch dux could not save, by
    /// session id, with that branch: the drift is reported once until it saves
    /// or moves again, rather than on every branch check.
    pub unsaved_branch_drifts: HashMap<String, String>,
    /// Whether `gh` is usable, as the last probe found.
    pub gh_status: GhStatus,
    /// Test-only injection point for the rare synchronous worker-spawn failure
    /// (PID/RLIMIT exhaustion in production). Consumed by the next
    /// `spawn_background_worker` call, which then behaves exactly as the real
    /// failure does: it logs, clears any in-flight key, and returns
    /// `BackgroundSpawn::SpawnFailed` without starting a thread. There is no way
    /// to provoke that failure honestly from a test without exhausting the
    /// machine's process table, which this project does not do.
    #[cfg(test)]
    pub(crate) force_worker_spawn_failure: bool,
    /// The same injection point for LOOP workers, which spawn through
    /// `spawn_loop_worker` and take `&self`, hence the atomic rather than a
    /// plain bool. Consumed (reset to false) by the next loop-worker spawn,
    /// which then returns `false` without starting a thread, exactly as a real
    /// `thread::Builder::spawn` failure does. It exists because a loop worker's
    /// caller may be holding a single-instance slot that only it can release.
    #[cfg(test)]
    pub(crate) force_loop_worker_spawn_failure: AtomicBool,
    /// State owned by the `gh` host probe: which hosts qualify, the generation
    /// stamp that keeps overlapping probes ordered, and the program to run.
    pub gh_probe: GhProbeState,
    /// Every pull request each agent has, found or attached, by session id:
    /// the in-memory mirror of `session_pull_requests`. What an agent shows
    /// is [`Engine::shown_pr`].
    pub agent_prs: HashMap<String, Vec<crate::model::AgentPr>>,
    /// Each agent's pull-request preferences, by session id: the in-memory
    /// mirror of `session_pr_prefs`. An agent with none has the defaults.
    /// An agent whose `hide_created_before` is set had detection switched
    /// off before pull requests were kept per row; one the sync finds that
    /// GitHub opened before then is recorded out of sight.
    pub pr_prefs: HashMap<String, crate::model::PrPrefs>,
    /// The agents whose last pull-request change holds in memory because its
    /// save failed. A re-read of the store leaves their rows and preferences
    /// alone, since the store still has what that change replaced; the next
    /// change that saves takes them off.
    pub pr_unsaved: std::collections::HashSet<String>,
    /// `Some` while the preferences behind `pr_prefs` could not be read,
    /// holding when to try the read again. Until a read succeeds the sync adds
    /// no pull request to any agent, since whether a new one belongs out of
    /// sight is in those preferences; the ones agents already have still
    /// refresh.
    pub pr_prefs_retry_at: Option<Instant>,
    /// Every branch each agent's worktree has been on, by session id, kept
    /// current wherever the branch list is written.
    pub branch_histories: HashMap<String, Vec<crate::branch_history::BranchHistoryEntry>>,
    /// A counter per agent that moves whenever its pull requests, their
    /// preferences or its branch list change.
    pub pr_revision: HashMap<String, u64>,
    /// The agents the branch-sync poller checks, shared with it.
    pub branch_sync_sessions: Arc<Mutex<Vec<BranchSyncEntry>>>,
    /// The agents the pull-request poller asks about, shared with it.
    pub pr_sync_sessions: Arc<Mutex<Vec<PrSyncEntry>>>,
    /// Arm state and single-instance guard for pull-request background work.
    /// See [`PrSyncControl`]: a bare `AtomicBool` could not keep the poller
    /// single-instance across a fast off-then-on.
    pub pr_sync: Arc<PrSyncControl>,
    /// Seconds between blind PR-sync safety polls, shared with the loop thread so
    /// a config reload can retune it live. `0` disables the blind poll (updates
    /// then come only from one-shot checks and foreground focus). Seeded from
    /// `config.ui.pr_poll_interval_seconds` at spawn and in `apply_reloaded_config`.
    pub pr_poll_interval_secs: Arc<AtomicU64>,
    /// Seconds between blind PR-sync polls for the agents in the list's Inactive
    /// tail, shared with the loop thread so a config reload can retune it live.
    /// `0` stops polling them at all. Seeded from
    /// `config.ui.pr_poll_inactive_interval_seconds` at spawn and in
    /// [`Engine::retune_after_config_swap`].
    pub pr_poll_inactive_interval_secs: Arc<AtomicU64>,
    /// When the blind poll last swept the Inactive tail, shared with the poller
    /// thread so the twelve-hour clock survives a poller respawn. The poller is
    /// torn down and started again on every GitHub-availability flip and on
    /// several config paths; a sweep instant living in the loop closure would
    /// reset to zero each time, which on a flapping `gh` means the slow clock
    /// never elapses. `None` is "never swept": the first iteration starts the
    /// clock rather than sweeping at once, because boot's own one-shot refresh
    /// has already covered every entry.
    pub pr_inactive_sweep_at: Arc<Mutex<Option<Instant>>>,
    /// The session ids that were in the Inactive tail the last time the PR-sync
    /// plan was derived. An id that leaves this set has just come back to life,
    /// and gets one immediate check rather than waiting out the slow clock it
    /// was on.
    pub pr_inactive_sessions: std::collections::HashSet<String>,
    /// Sessions that left the Inactive tail and whose one immediate
    /// pull-request check was refused (GitHub unavailable, a check already in
    /// flight, the debounce). The next plan rebuild retries each of them once
    /// and then lets it go: the agent is active now, so the ordinary poll is
    /// looking after it, and a set that retried forever would be a queue nobody
    /// drains.
    pub pr_return_checks_owed: std::collections::HashSet<String>,
    /// What the pull-request sync last learned about each of an agent's
    /// branches, by session id and then branch name: what puts the earlier
    /// branches in turn and tells a gone ref to be looked up by head name.
    /// Runtime only: after a restart the turns simply start over.
    pub pr_branch_asks: HashMap<String, HashMap<String, crate::worker::BranchAskRecord>>,
    /// Each agent's own repository, by session id: the one its worktree's
    /// remote names, as the pull-request sync or an attach lookup last read
    /// it. A pull request there is named `#418`, one anywhere else
    /// `acme/infra#77`. Runtime only: until a worker has read it, no pull
    /// request counts as the agent's own.
    pub pr_own_repos: HashMap<String, crate::git::GitHubRemote>,
    /// The repository each agent's checkout names as its `origin`, by session
    /// id, read from git with no GitHub access and on any host. Only the agent
    /// list's search reads it, through [`Self::search_repository`]; naming a
    /// pull request reads `pr_own_repos` alone. Runtime only, read when dux
    /// starts and when an agent gains a checkout.
    pub checkout_repos: HashMap<String, crate::git::GitHubRemote>,
    /// Agents whose branch moved while their pull-request check could not run
    /// (one for the old branch was still in flight, or inside its debounce).
    /// Each is owed exactly one check for the branch it is on, dispatched when
    /// the running check finishes or the debounce window passes.
    pub pr_branch_checks_owed: std::collections::HashSet<String>,
    /// Seconds between branch-sync sweeps, shared with the loop thread so a
    /// config reload can retune it live. `0` reaching the loop means "nap and
    /// look again", never "exit": the thread stays live so
    /// `branch_sync_worker_started` keeps meaning "a thread is live". Seeded
    /// from `config.ui.branch_sync_interval` at spawn and in
    /// [`Engine::retune_after_config_swap`].
    pub branch_sync_interval_secs: Arc<AtomicU64>,
    /// Observation points on the branch-sync wait, shared with the loop thread.
    pub branch_sync_wait: Arc<BranchSyncWait>,
    /// Active PR-check backoff windows, keyed by GitHub host (`host -> until`).
    /// A host present with a future instant means every PR-check path (the
    /// batched safety poll AND the event-driven one-shot checks) skips that host
    /// until then, because its GraphQL quota ran low or `gh` is hard-failing.
    /// Per-host so one unreachable GitHub Enterprise host doesn't pause checks
    /// for a healthy github.com. Shared so both the loop and the one-shot checks
    /// read and update it.
    pub pr_backoff: Arc<Mutex<crate::gh::BackoffSnapshot>>,
    /// Session IDs spawned with resume args and the wall-clock time the resume
    /// attempt began. Used for one-shot fallbacks when resume exits quickly or
    /// hangs without rendering visible output.
    pub resume_fallback_candidates: HashMap<TabId, Instant>,
    /// Tabs whose CURRENT run was launched with the provider's resume flag.
    ///
    /// Distinct from `resume_fallback_candidates`, which the fallback sweep
    /// retires the moment it decides a resume needs no retry: a resume that the
    /// provider REFUSED with real output is exactly the case that sweep drops,
    /// and the exit path still has to know the run was a resume so it can say
    /// so. Seeded with the candidate and cleared with the rest of the tab's
    /// runtime, so it never outlives the run it describes.
    pub resumed_tab_runs: HashSet<TabId>,
    /// Session IDs whose worktree is currently being removed by a background
    /// worker. Prevents duplicate delete requests from spawning a second
    /// worker while the first is still running; also drives the dimmed
    /// visual cue on the left pane row so the user can see the in-flight
    /// state.
    pub pending_deletions: HashSet<String>,
    /// The live repository verdict for each STANDALONE agent's folder, keyed by
    /// session id. A managed agent never has an entry: its worktree is a
    /// repository by construction.
    ///
    /// The verdict is decided on the engine rather than re-derived per surface,
    /// because it shells out to git and two surfaces asking at different moments
    /// would disagree. Filled by a background probe, never on the engine thread,
    /// at load and creation, refreshed when the changes panel opens, and carried
    /// on the wire so a browser renders the answer the server acted on.
    ///
    /// An absent entry means "not probed yet", which every reader must treat as
    /// [`crate::git::FolderRepoStatus::Indeterminate`]: quiet, honest, and no
    /// mutations. Read it through [`Engine::folder_repo_status`], never
    /// directly, so that default can never be forgotten.
    pub folder_repo_statuses: HashMap<String, crate::git::FolderRepoStatus>,
    /// Agents whose worktree branch sync last found with no branch checked out
    /// (a detached checkout, a rebase or a bisect in progress). Runtime only:
    /// it is a fact about the worktree right now, reported by branch sync when
    /// it changes. Read it through [`Engine::no_branch_checked_out`].
    pub no_branch_checked_out: HashSet<String>,
    /// The changed-files failure streaks, shared by BOTH pollers.
    ///
    /// One tracker so the terminal UI and the web say the same thing about the
    /// same failing repository. Fed through
    /// [`Engine::note_changed_files_outcome`], never directly.
    pub changed_files_failures: crate::changes_status::ChangedFilesFailures,
    /// Session IDs whose worktree-removing delete has committed to tearing down
    /// but whose worktree has not yet been removed (the whole grace window from
    /// `begin_delete_session` through `WorktreeRemoveCompleted`). Unlike
    /// `pending_deletions`, which is only set once the async removal worker is
    /// actually dispatched (after the PTYs reap), this is set synchronously the
    /// moment teardown begins, so `create_tab`/`launch_agent` can refuse to spawn a
    /// fresh provider into a worktree that is about to be removed.
    pub closing_sessions: HashSet<String>,
    /// Maps session IDs to the exact Busy message set by
    /// `begin_delete_session`. Used by the worker event handler to decide
    /// whether the current status-line content was set by this deletion (and
    /// should be cleared) or by an unrelated operation (and should be left
    /// alone). Cleared per-session when the worker event arrives.
    pub deletion_busy_messages: HashMap<String, StatusText>,
    /// The worktree the changed-files poller watches, shared with it.
    pub watched_worktree: Arc<Mutex<Option<PathBuf>>>,
    /// Coalescing state for [`Engine::spawn_changed_files_refresh`]: at most one
    /// reader thread and at most one queued worktree, newest wins. Shared by
    /// handle with the reader so the worker and the requesters agree about
    /// whether a read is in flight.
    pub changed_files_refresh: Arc<Mutex<ChangedFilesRefreshQueue>>,
    /// The session id whose worktree is currently watched for changed files.
    /// Runtime state only (never config/persisted): paired with
    /// `watched_worktree` so the `ViewModel` can tell a client which session the
    /// global `staged_files`/`unstaged_files` belong to. A web client viewing a
    /// DIFFERENT session than this global watch shows a loading state rather than
    /// the wrong session's files (cross-tab safety). Written exclusively by
    /// [`Engine::set_watched_session`].
    pub watched_session_id: Option<String>,
    /// Whether any provider or terminal is running, shared with the web's
    /// changed-files poller to pick its cadence.
    pub has_active_processes: Arc<AtomicBool>,
    /// What a web serve keeps for the life of this engine, which is the life
    /// of this dux process, rather than for one serve: the web layer's address
    /// admission (bans held in memory, failure counts, waits). Every serve this
    /// process starts (`dux server`, the flip, the background server turned off
    /// and on) shares it, so a ban said to hold "until dux restarts" does.
    /// Opaque here; the web layer owns its type.
    pub serve_memory: ServeMemory,
    /// The audience for statuses minted while processing the CURRENT command.
    /// Transient, never persisted: the single-threaded engine actor sets it to
    /// the originating connection's [`StatusScope`] before processing a web
    /// `ApplyWire` and resets it to [`StatusScope::All`] afterwards. The command
    /// mint sites (the synchronous outcome, `op.pending_status()`, `spawn_status_op`,
    /// and `spawn_command_worker`'s busy) stamp `scope = current_origin` so a web
    /// operation's toasts reach only that connection. Defaults to `All`, which is
    /// the TUI's permanent value (it never sets an origin), so TUI behaviour is
    /// unchanged.
    pub current_origin: crate::statusline::StatusScope,
    /// Set of currently-running operations. See `InFlightKey` for the
    /// allowed variants. Inserted by `mark_in_flight` before spawning a
    /// worker; cleared by `clear_in_flight` when the worker's completion
    /// event arrives.
    pub in_flight: InFlightSet,
    /// Expected branch names for in-flight intentional renames, keyed by
    /// session id. Set alongside `InFlightKey::BranchRename` at dispatch and
    /// cleared in `BranchRenameCompleted`. `BranchSyncReady` consults it so it
    /// only silently skips a mid-rename session when the observed branch is the
    /// still-pending old name or the expected new name; an *unexpected* value
    /// while a rename is in flight is logged rather than silently swallowed.
    pub rename_expected: HashMap<String, RenameExpectation>,
    /// Last-checked timestamps for the one-shot PR-check rate-limiter.
    /// Keyed by `session_id`; written by `process_worker_event`'s
    /// `PrStatusReady` arm and read by `spawn_pr_check_for_session` to
    /// skip checks made within the last 10 seconds.
    pub pr_last_checked: HashMap<String, Instant>,
    /// Guard so the long-lived `changed-files` poller is spawned at most once
    /// for the engine's life. Both `App::run` and the web engine-actor spawn
    /// the global workers, and the in-process TUI↔server flip hands the same
    /// engine (with its workers already running) to the other surface, which
    /// re-calls the spawn helpers. Without this guard a flip would start a
    /// second concurrent poller. `AtomicBool` so the `&self` spawn helper can
    /// flip it; never shared across threads (`Engine` is `!Send`).
    pub changed_files_poller_started: AtomicBool,
    /// Guard so the long-lived `branch-sync` poller is spawned at most once.
    /// Same rationale as `changed_files_poller_started`.
    pub branch_sync_worker_started: AtomicBool,
    /// Tracks when each agent's PTY last received data. A single poller
    /// ([`Engine::poll_pty_activity`]) consumes each provider's
    /// `take_received_data` flag once per tick and stamps `now` here; the
    /// streaming/"working" predicate ([`Engine::is_agent_streaming`]) reads it.
    /// Owned by the engine (not a surface) so both the TUI and the web actor
    /// project the same activity state, and because `take_received_data` is a
    /// consuming read that may have exactly one poller. The TUI and web actor
    /// never run simultaneously by construction, so single ownership is safe,
    /// and the in-process flip carries this map across automatically with the
    /// engine.
    pub pty_activity: HashMap<String, Instant>,
    /// The wall-clock time beside each companion terminal's `pty_activity`
    /// stamp, taken at the same poll. A terminal's projected `updated_at` reads
    /// it, because a monotonic `Instant` does not advance while the machine
    /// sleeps and so cannot be mapped back onto the wall clock.
    pub terminal_activity_at: HashMap<String, chrono::DateTime<Utc>>,
    /// When the user last forwarded keystrokes to each agent's PTY. The terminal
    /// echoes typing back as PTY output, which would otherwise read as the agent
    /// streaming ([`Engine::is_agent_streaming`]) and falsely light the working
    /// indicator, so the predicate voids streaming while an entry is fresh.
    /// Stamped through [`Engine::note_pty_input`] when forwarding interactive
    /// input to an agent, never for a companion terminal, whose output does not
    /// feed an agent's working state. Engine-owned for the same reason as
    /// `pty_activity`: every surface must project identical working state.
    ///
    /// Invariant: cleared wherever `pty_activity` is cleared, so the two never
    /// drift; a new teardown path must drop both entries.
    pub pty_input: HashMap<String, Instant>,
    /// When a pointer report (a wheel notch or a click) was last forwarded to
    /// each PTY, and for how long it suppresses. Separate from `pty_input`
    /// because the two answer opposite questions about the same byte: a
    /// forwarded wheel must never read as the user typing, but it does make the
    /// child repaint, and a repaint the user asked for is not the agent working.
    /// While an entry here is fresh, [`Engine::is_agent_streaming`] stops
    /// inferring working from output text and defers to the agent's own
    /// `OSC 9;4` report. The window is per entry rather than one constant,
    /// because a scroll and a click suppress for very different lengths (see
    /// [`pointer_suppression_window`]). Stamped through
    /// [`Engine::note_pty_write`].
    ///
    /// Invariant, as for `pty_input`: cleared wherever `pty_activity` is
    /// cleared, so the maps never drift.
    pub pty_pointer: HashMap<String, PointerStamp>,
    /// PTYs somebody sent input to during the run now in flight: a keystroke,
    /// a paste, a macro, a click or a wheel notch, from either surface. Answers
    /// "did anybody use this run", which exempts a brief run from the rapid-exit
    /// failure (see [`RAPID_EXIT_WINDOW`]).
    /// Separate from `pty_input`, which answers "is somebody typing right now"
    /// for the Typing cue, echo suppression and attention, so marking a write
    /// here never changes any of those. Traffic nobody caused is never marked: a
    /// focus report is classified out by [`Engine::note_pty_used`], and the
    /// emulator's own query replies never pass through a surface's write path.
    ///
    /// Invariant, as for `pty_input`: cleared wherever `pty_activity` is
    /// cleared, so an entry can only belong to the run in flight.
    pub pty_used: HashSet<String>,
    /// Tabs (keyed by tab id) that have raised a "needs attention" signal that
    /// has not yet been looked at. Memory-only runtime state, never persisted.
    /// Like `working`/`has_output`, it does not survive a restart.
    /// Populated by [`Engine::poll_agent_signals`] (which suppresses a signal on
    /// a tab the user is engaged with) and cleared when the user looks at or
    /// tears down the tab. The sidebar rolls this up across an agent's tabs.
    pub needs_attention: HashSet<TabId>,
    /// Tabs, keyed by tab id, whose last run ended badly: a launch that failed
    /// outright, or a process that exited non-zero. The value is the verdict
    /// (see [`crate::tab_verdict::TabRunVerdict`]): how the run ended, when, and
    /// the last lines it had on screen, captured once as it ended. The card it
    /// exists for is a diagnosis surface, so it carries the diagnosis rather
    /// than a boolean's "something went wrong". Published per tab as
    /// [`crate::viewmodel::AgentTabView::last_run_failed`], whose truth is that
    /// an entry exists, and
    /// [`crate::viewmodel::AgentTabView::last_run_verdict`]. It is what stops a
    /// surface from launching a dormant tab on selection alone, so a tab that
    /// keeps failing does not relaunch every time the user looks at it.
    ///
    /// Unlike every other tab-keyed map this one is not about a live process; it
    /// exists to outlive the process it describes. Cleared when a launch is
    /// dispatched for the tab, since any launch is somebody asking for one, and
    /// forgotten when the tab's row goes. [`Engine::clear_tab_runtime`] clears
    /// it too, because every deliberate end funnels there; the exit prune is the
    /// one caller that must not lose the verdict, and it records it after
    /// calling that teardown.
    ///
    /// Memory-only, like `needs_attention`, so every tab comes back dormant with
    /// a clean slate and a restart is a way out of a tab that was failing.
    pub failed_tab_runs: HashMap<TabId, crate::tab_verdict::TabRunVerdict>,
    /// The most recent `OSC 9;4` progress report per tab (keyed by tab id), with
    /// the moment the engine observed it. [`Engine::is_agent_streaming`] treats a
    /// fresh report as authoritative for the "working" indicator, overriding the
    /// output-activity heuristic; a stale report (older than
    /// [`PROGRESS_AUTHORITY_WINDOW`]) is ignored and the heuristic resumes.
    /// Memory-only; dropped on tab teardown so a crashed agent can never leave a
    /// spinner stuck on.
    pub pty_progress: HashMap<TabId, ProgressReport>,
    /// Wall-clock timestamp of when the user was last actively looking at each
    /// tab (keyed by tab id): the TUI stamps the focused-interactive agent tab
    /// each tick; the web stamps a tab on PTY subscribe (opening its live view).
    /// A fresh entry (within [`ATTENTION_ENGAGED_WINDOW`]) both suppresses a new
    /// attention signal and clears an existing one, so an agent you are already
    /// looking at never nags you. Typing is handled separately via `pty_input`.
    pub agent_viewed: HashMap<TabId, Instant>,
    /// Wall-clock timestamp of the last companion-terminal foreground refresh.
    /// [`Engine::refresh_terminal_foregrounds`] throttles itself against this so
    /// callers can invoke it every tick while the actual `tcgetpgrp` probe runs
    /// at most once per [`FOREGROUND_REFRESH_INTERVAL`]. `None` until the first
    /// refresh runs. Wall-clock, not tick counts.
    pub last_foreground_refresh: Option<Instant>,

    /// Web-side `HandlerStatusOp`s awaiting completion, keyed by the op's opaque
    /// id. These three ops run entirely server-side (the web actor drives them);
    /// the busy is emitted from `apply_wire` carrying the op's id, and the final
    /// is resolved when the operation's worker chain completes. The TUI drives the
    /// same worker chains with `status_op_id == None`, so these registries stay
    /// empty for it. The op is popped (consumed) exactly once at resolution.
    ///
    /// Checkout-default-branch: resolved in `process_worker_event`'s
    /// `NonDefaultBranchCheckoutCompleted` handler (both Ok and Err finals are
    /// produced there).
    pub pending_web_checkout_ops: HashMap<String, HandlerStatusOp<WebCheckoutOutcome>>,
    /// "Change base branch" ops, keyed by the op's opaque id. Unlike the three
    /// web registries around it this one serves BOTH surfaces: every change,
    /// whichever surface asked, runs through
    /// [`Engine::change_project_base_branch`], which registers its op here, and
    /// `process_worker_event`'s `ProjectBaseBranchChanged` handler consumes it
    /// once with the final.
    pub pending_change_base_ops: HashMap<String, HandlerStatusOp<ChangeBaseOutcome>>,
    /// Add-project "Check Out & Add": SUCCESS is resolved in
    /// `drive_add_project_followup` (after the inline add); the switch FAILURE is
    /// resolved in `process_worker_event`'s `NonDefaultBranchCheckoutCompleted`
    /// Err handler. Mutually exclusive, so the op is consumed once.
    pub pending_web_add_project_ops: HashMap<String, HandlerStatusOp<WebAddProjectOutcome>>,
    /// New-agent-from-PR lookup: the SUCCESS handoff (the lookup resolved, the
    /// create dispatch's busy, keyed by the shared create op's opaque id, takes
    /// over) is resolved in `drive_pr_lookup_followup` as a `Final::Clear`; the
    /// lookup FAILURE is resolved in `process_worker_event`'s `PullRequestResolved`
    /// Err handler.
    pub pending_web_pr_lookup_ops: HashMap<String, HandlerStatusOp<WebPrLookupOutcome>>,
    /// Project settings a browser asked for, by the id their
    /// `ProjectPersistenceCompleted` carries: added by
    /// [`Engine::dispatch_project_setting`] and removed by the web layer when
    /// it answers the browser. Routing reads it, so the web is the one surface
    /// that mirrors such a save into `config.toml` and reports it.
    pub pending_web_project_saves: HashSet<String>,
    /// Repository clones, for either surface: each one's op waiting on its
    /// worker, and the git processes quitting dux stops. A clone that stops
    /// short of a project resolves its op in `process_worker_event`; one ready
    /// to add hands off to its agent create in [`Engine::finish_clone`].
    pub clones: crate::clone_project::Clones,
    /// Manual PR-attach ops (the "Resolving PR to attach…" busy). SHARED by
    /// both surfaces, because the whole resolve→attach flow completes
    /// engine-side: the busy is minted in
    /// [`Engine::dispatch_attach_pull_request`] and the final (attached, or the
    /// failure) is resolved in `process_worker_event`'s `PullRequestResolved`
    /// attach arm. One keyed op spans resolve→attach; the `AttachPullRequest`
    /// wire command itself mints no second busy.
    pub pending_pr_attach_ops: HashMap<String, HandlerStatusOp<PrAttachOutcome>>,
    /// Recreate-working-copy ops (the "Recreating the working copy for agent …"
    /// busy), SHARED by both surfaces because the whole flow completes
    /// engine-side. Keyed by **session id**, which is what the completion
    /// `WorkingCopyRecreated` event carries, and consumed exactly once by
    /// `process_working_copy_recreated`, which resolves it against a
    /// [`RecreateOutcome`] it can only assemble there, or handed on to a
    /// [`PendingTabRestart`] when the confirmation asked for the tabs that
    /// cannot follow the folder to be restarted.
    pub pending_recreate_ops: HashMap<String, PendingRecreate>,
    /// Web-side async worktree-deletion ops (the "Removing worktree for agent …"
    /// busy). Keyed by **session id** (the completion `WorktreeRemoveCompleted`
    /// event carries `session_id`, so it is the natural correlation handle), not
    /// the op's opaque id. The busy is emitted from `drive_delete_followup`'s
    /// `AsyncStarted` branch carrying the op's id; the final is resolved in the
    /// same followup's `WorktreeRemoveSucceeded` / `WorktreeRemoveFailed` branches
    /// against a [`WebDeleteOutcome`]. The TUI drives the same worker chain but
    /// keeps its own op in the App layer, so this registry stays empty for it.
    pub pending_delete_ops_web: HashMap<String, HandlerStatusOp<WebDeleteOutcome>>,
    /// Snapshot of the agent a deferred WEB delete is about, because the web vanishes the
    /// record at dispatch: inserted there, consumed by the completion either way, unread by
    /// the TUI path, which still holds the record when its own completion lands.
    pub pending_delete_reports_web: HashMap<String, crate::wire::DeleteReportFacts>,

    /// Create-agent ops: the create busy and its progress re-emits, shared by
    /// every surface because the busy is emitted engine-side and its final
    /// wording is identical everywhere. Keyed by the op's opaque id, which
    /// threads from the `DispatchCreateAgentRequest` dispatch through
    /// `AgentLaunchKind::Create.status_op_id` so it survives the worktree
    /// creation and PTY launch and is still present at completion. Resolved
    /// engine-side against a [`CreateLaunchOutcome`], producing a keyed `Status`
    /// reaction returned alongside the View as a `Multi`. Progress re-emits
    /// through `op.progress(message)` without consuming the op.
    pub pending_create_ops: HashMap<String, HandlerStatusOp<CreateLaunchOutcome>>,

    /// Web-side reconnect / force-restart launch ops (the "Launching agent…" /
    /// "Starting fresh agent…" busy). The web counterpart to the TUI's
    /// `App.pending_reconnect_ops`: the TUI and web both resolve these from the
    /// `AgentLaunchReady`/`AgentLaunchFailed` View, but each on its OWN surface so
    /// the engine does not double-emit. Keyed by **session id** (the launch
    /// completion carries the session, the natural correlation handle). The busy
    /// is minted in `reconnect_session`; the final is resolved in
    /// `drive_web_launch_followup` against a [`LaunchOutcome`]. Empty for the
    /// TUI, which keeps its own op in the App layer.
    pub pending_web_launch_ops: HashMap<String, HandlerStatusOp<LaunchOutcome>>,

    /// The status keys of operations that are still running, shared by handle
    /// with whichever surface's [`crate::statusline::KeyedStatusController`] is
    /// rendering them.
    ///
    /// The whole answer to whether a spinner has been abandoned or the work is
    /// merely slow: the engine registers a key when it starts the operation
    /// behind it, and the controller retires the key when a final lands on it.
    /// It does not enumerate the op registries above, which are not the only
    /// things that emit a keyed busy, and an enumeration is a list a future
    /// registry gets left off. See [`crate::statusline::LiveStatusKeys`] for how
    /// each half fails safely.
    pub live_status_keys: crate::statusline::LiveStatusKeys,

    /// The opaque create-op id minted by the MOST RECENT synchronous
    /// `DispatchCreateAgentRequest` dispatch within the current `apply_wire`
    /// call, surfaced to the caller as [`crate::wire::WireCommandOutcome::created_op_id`].
    /// `apply_wire` clears this to `None` before dispatching and reads (takes) it
    /// after, so the value reflects exactly this command's create. The engine
    /// actor is single-threaded, so there is no cross-command race. It lets a REST
    /// create handler correlate ITS exact new session via
    /// [`Engine::created_session_for_op`] instead of a racy "first id not in the
    /// pre-snapshot" set-difference (which could return a concurrent create's
    /// session). `None` for every non-create command and for the from-PR create
    /// (whose create op is minted later, inside the PR-lookup followup).
    pub last_created_op_id: Option<String>,

    /// What a client that asked for a change can learn about how it ended. See
    /// [`crate::operations`] for the ids and the completion points.
    pub operations: crate::operations::Operations,

    /// The record of the change [`Engine::apply_wire_operation`] is dispatching
    /// right now, for facts learned before the change has a key of its own.
    pub operation_in_dispatch: Option<String>,

    /// Who is attached to which agent tab and terminal, asked by every change
    /// that would end one. See [`crate::attachments`].
    pub attachments: crate::attachments::Attachments,

    /// Who is asking for the change being dispatched right now; set by the web
    /// layer around each request, and `None` means the terminal UI asked.
    pub dispatch_policy: Option<crate::attachments::Policy>,

    /// Maps a create op's opaque id to the session it produced (and when), filled
    /// in the launch-ready Create branch once the worker-minted session lands. A
    /// REST create handler holding the op id (from `WireCommandOutcome.created_op_id`)
    /// resolves its exact session here. Bounded: pruned on every insert of entries
    /// past [`CREATED_SESSION_TTL`] or whose session no longer exists, so a
    /// long-running server cannot accumulate stale entries.
    pub created_session_by_op: HashMap<String, (String, Instant)>,

    /// Removal coordination: the per-worktree registry of operations in flight,
    /// the removals announced on it, and the project-delete cascades waiting
    /// on them. See [`removal`].
    pub removal_coordination: RemovalCoordination,
}

/// Shows what the engine is managing (its paths, projects, agents and tabs);
/// the runtime machinery around them (process handles, workers, caches) is
/// left out.
impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("paths", &self.paths)
            .field("projects", &self.projects)
            .field("sessions", &self.sessions)
            .field("agent_tabs", &self.agent_tabs)
            .finish_non_exhaustive()
    }
}

/// Handler-computed outcome for a create-agent op (see
/// [`Engine::pending_create_ops`]). The create launch resolves to one of these in
/// the engine's launch-ready / launch-failed handlers; the resolver (declared at
/// the `DispatchCreateAgentRequest` dispatch site) maps it to the final user
/// message, byte-identical to the pre-op wording on both surfaces.
#[derive(Debug)]
pub enum CreateLaunchOutcome {
    /// The session was committed and the agent surface is ready. `status_message`
    /// is the create-kind success line.
    Committed {
        /// The create's success line.
        status_message: StatusText,
        /// Which surfaces withhold that line. A create whose pane launches and
        /// streams confirms nothing; one whose sentence carries a fact the
        /// screen does not show still does.
        quiet_on: crate::statusline::QuietSurfaces,
        /// The line is a warning rather than an info: it carries something the
        /// user must act on, so it stays on screen longer.
        warns: bool,
    },
    /// The session committed but its startup command failed; `branch_name` and
    /// `error` build the startup-failure line, and `notes` (what the create's
    /// notes said, such as that the agent is a fresh copy of a pull request)
    /// follow it when there were any.
    StartupFailed {
        /// The agent's name.
        branch_name: String,
        /// Why the startup command failed.
        error: String,
        /// What the create's notes said, when it had any.
        notes: Option<StatusText>,
    },
    /// `session_store.upsert_session` failed before the session could be
    /// committed; `error` is the persistence error.
    PersistFailed {
        /// The store's error.
        error: String,
        /// The name the create had settled on, when it had one.
        attempted_name: Option<String>,
        /// The working copy's folder (home-shortened) when this create made
        /// it, which stays on disk with no agent naming it.
        left_folder: Option<String>,
        /// The branch when dux created it for this agent, which stays too.
        left_branch: Option<String>,
    },
    /// The launch (or the create worker) failed; `message` is the already-formatted
    /// error line. `attempted_name` is the name the create had settled on, when
    /// it had.
    Failed {
        /// The failure line.
        message: StatusText,
        /// The name the create had settled on, when it had one.
        attempted_name: Option<String>,
    },
}

/// Handler-computed outcome for a reconnect / force-restart launch op, shared by
/// BOTH surfaces (the web's [`Engine::pending_web_launch_ops`] and the TUI's
/// `App::pending_reconnect_ops`). The resolver maps it to the final user message
/// via [`launch_outcome_final`], the ONE mapper both surfaces call so the wording
/// cannot drift.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    /// Reconnect / force-reconnect succeeded; `status_message` is the success line.
    Ready {
        /// The success line.
        status_message: StatusText,
        /// Which surfaces withhold that line. A resumed pane relaunches and
        /// paints its prior conversation, so it confirms nothing; a pane that
        /// comes up empty still has to say why.
        quiet_on: crate::statusline::QuietSurfaces,
    },
    /// Reconnect failed; `branch_name`/`message` build the reconnect-failure line.
    ReconnectFailed {
        /// The agent's name.
        branch_name: String,
        /// Why the relaunch failed.
        message: String,
    },
    /// Force-restart failed; `branch_name`/`message` build the fresh-restart line.
    ForceReconnectFailed {
        /// The agent's name.
        branch_name: String,
        /// Why the restart failed.
        message: String,
    },
    /// The session vanished between dispatch and launch; the busy is cleared with
    /// no replacement message.
    Missing,
}

/// Map a [`LaunchOutcome`] to the final wording shared by web and TUI reconnect
/// operations.
pub fn launch_outcome_final(o: &LaunchOutcome) -> Final {
    match o {
        LaunchOutcome::Ready {
            status_message,
            quiet_on,
        } => Final::info(status_message.clone()).quiet_on(*quiet_on),
        LaunchOutcome::ReconnectFailed {
            branch_name,
            message,
        } => Final::error(status_text![
            "Reconnect failed for agent ",
            q(branch_name),
            format!(": {message}")
        ]),
        LaunchOutcome::ForceReconnectFailed {
            branch_name,
            message,
        } => Final::error(status_text![
            "Fresh restart failed for agent ",
            q(branch_name),
            format!(": {message}")
        ]),
        LaunchOutcome::Missing => Final::clear(),
    }
}

/// Handler-computed outcome for a recreate of a working copy (see
/// [`Engine::pending_recreate_ops`]).
///
/// The checkout's own answer travels with what the agent was RUNNING when it
/// landed, which is why this op resolves in the handler at all: the tab the
/// confirmation warned about may have been stopped while the checkout ran, and a
/// final telling the user to stop a process that already ended is a lie the
/// dispatch could not have avoided.
#[derive(Debug)]
pub struct RecreateOutcome {
    /// The branch arm the checkout took, or the sentence explaining what stopped
    /// it.
    pub result: Result<crate::working_copy::RecreatedBranch, String>,
    /// The tabs live at completion, empty when none is.
    pub live: crate::working_copy::RunningTabs,
    /// What dux did to the tabs it restarted, when the confirmation asked it to
    /// and there was something to restart.
    pub restart: Option<crate::working_copy::TabRestartReport>,
}

/// A recreate waiting for its checkout: the status op its outcome resolves,
/// and, when the confirmation asked for the tabs that cannot follow the folder
/// to be restarted once the checkout lands, which tabs those were when it
/// asked.
#[derive(Debug)]
pub struct PendingRecreate {
    pub(crate) op: HandlerStatusOp<RecreateOutcome>,
    /// The tabs to restart, captured with the request: exactly the set the
    /// attachment guard reserved, so a tab that comes up during the checkout,
    /// which nothing reserved and somebody may have attached to since, is
    /// never stopped. `None` when no restart was asked for.
    pub(crate) restart_targets: Option<Vec<(TabId, crate::model::ProviderKind)>>,
}

/// Handler-computed outcome for a web async worktree-deletion op (see
/// [`Engine::pending_delete_ops_web`]). The completion event knows whether the
/// git removal succeeded; the followup additionally observes whether the session
/// record is still present (driving the `FinishDeleteSession` cascade vs the
/// already-gone fallback). The resolver (declared at dispatch) maps this to the
/// final user message, byte-identical to the pre-op web wording.
#[derive(Debug)]
pub enum WebDeleteOutcome {
    /// Git removal succeeded and a report could be authored for it: either the
    /// session was still present and the `FinishDeleteSession` cascade produced
    /// this message, or the web's deferred delete had vanished it and the
    /// message came from the snapshot it left behind. `refused` is true when git
    /// would not delete one of the branches, which leaves the user something to
    /// clean up and is the difference between an info and a warning.
    Succeeded {
        /// The report.
        message: StatusText,
        /// Whether git refused to delete one of the branches.
        refused: bool,
    },
    /// Git removal succeeded but the session was already gone (e.g. its project
    /// was removed) before the worker reported back.
    SucceededGone,
    /// Git removal failed; `message` is the authored failure sentence, which
    /// names the agent when the dispatch-time snapshot was still there to name it.
    Failed {
        /// The failure sentence.
        message: StatusText,
    },
    /// Git removal succeeded but the post-removal `FinishDeleteSession` cascade
    /// failed; `message` is the formatted error.
    CleanupFailed {
        /// The formatted error.
        message: String,
    },
}

/// Handler-computed outcome for the web checkout-project-default-branch op. The
/// final message is built by the op's resolver from this plus the project name
/// captured at dispatch. Covers every terminal path of the two-worker chain: the
/// inspection (worker 1) can short-circuit with already-leading / heuristic /
/// inspect-failed before any switch runs, and the switch (worker 2) finishes
/// with success / failure.
#[derive(Debug)]
pub enum WebCheckoutOutcome {
    /// The `git switch` (worker 2) succeeded onto `target_branch`; `base` says
    /// whether it became the project's base.
    Ok {
        /// The branch switched to.
        target_branch: String,
        /// What became of the project's base.
        base: ProjectBaseAdoption,
    },
    /// The `git switch` (worker 2) failed; `repo_path` is the source checkout path.
    Failed {
        /// The branch the switch was for.
        target_branch: String,
        /// The checkout the switch ran in.
        repo_path: String,
    },
    /// Worker 1 found the project already on its leading branch; no switch ran.
    /// `base` as for `Ok`.
    AlreadyLeading {
        /// The branch the checkout is on.
        current_branch: String,
        /// What became of the project's base.
        base: ProjectBaseAdoption,
    },
    /// Worker 1 could only heuristically guess the default branch, so it refused.
    Heuristic {
        /// The branch the checkout is on.
        current_branch: String,
    },
    /// Worker 1's inspection itself failed.
    InspectFailed {
        /// Why the inspection failed.
        error: String,
    },
}

/// What a finished "check out the default branch" did to the project's base,
/// the branch new worktrees start from. The base moves only once SQLite has
/// saved it, so memory and disk always agree on it.
#[derive(Debug)]
pub enum ProjectBaseAdoption {
    /// It already was the checked-out branch.
    Unchanged,
    /// It is the checked-out branch now, saved.
    Moved,
    /// SQLite refused the new base, so the base stayed `previous` (`None` when
    /// the project had none recorded); `reason` is the refusal.
    SaveFailed {
        /// The base that stayed, or `None` when there was none.
        previous: Option<String>,
        /// Why SQLite refused the new base.
        reason: String,
    },
}

impl ProjectBaseAdoption {
    /// Whether the base is a different branch than before.
    pub fn moved(&self) -> bool {
        match self {
            Self::Moved => true,
            Self::Unchanged | Self::SaveFailed { .. } => false,
        }
    }

    /// The sticky error a failed save ends the checkout with, in place of the
    /// confirmation; `None` when the save did not fail. Both surfaces print this.
    pub(crate) fn save_failure_message(
        &self,
        project_name: &str,
        branch: &str,
    ) -> Option<StatusText> {
        self.save_failure_message_advising(
            project_name,
            branch,
            " Check out the default branch again once the problem is fixed.",
        )
    }

    /// [`Self::save_failure_message`] for a "Change base branch", whose advice
    /// is to run that action again.
    pub(crate) fn change_base_save_failure_message(
        &self,
        project_name: &str,
        branch: &str,
    ) -> Option<StatusText> {
        self.save_failure_message_advising(
            project_name,
            branch,
            " Change the base branch again once the problem is fixed.",
        )
    }

    fn save_failure_message_advising(
        &self,
        project_name: &str,
        branch: &str,
        advice: &str,
    ) -> Option<StatusText> {
        let Self::SaveFailed { previous, reason } = self else {
            return None;
        };
        let lead = status_text![
            "The folder of project ",
            q(project_name),
            " is on ",
            q(branch)
        ];
        let middle = if let Some(previous) = previous {
            status_text![
                lead,
                ", but new worktrees still branch from ",
                q(previous),
                format!(" because dux could not save the new base ({reason})."),
            ]
        } else {
            status_text![
                lead,
                format!(
                    ", but dux could not save it as the base new worktrees branch from \
                 ({reason}), so the project still has no base branch recorded."
                ),
            ]
        };
        Some(status_text![middle, advice.to_string()])
    }
}

/// What a finished "Change base branch" came to, computed where its worker's
/// answer lands so the base can be saved first. Resolved into the one final
/// both surfaces show by [`change_base_final`].
#[derive(Debug)]
pub enum ChangeBaseOutcome {
    /// The folder is on `branch` (switched just now, or already there) and the
    /// save of the base came to `base`.
    Changed {
        /// The branch that became the base.
        branch: String,
        /// Whether the folder was on it already, so nothing was checked out.
        folder_was_on_it: bool,
        /// What became of the saved base.
        base: ProjectBaseAdoption,
    },
    /// Nothing ran: the folder, or the branch, did not allow it.
    Refused {
        /// The branch asked for.
        branch: String,
        /// What refused it.
        failure: crate::base_branch::BaseBranchChangeFailure,
        /// The project folder.
        repo_path: String,
    },
}

/// Push `names` as chips joined the way a sentence lists them: "a", "a and
/// b", "a, b and c".
fn push_quoted_list(text: &mut StatusText, names: &[String]) {
    for (index, name) in names.iter().enumerate() {
        if index > 0 {
            text.push(if index + 1 == names.len() {
                " and "
            } else {
                ", "
            });
        }
        text.push_quoted(name);
    }
}

/// The final for a "Change base branch", for both surfaces.
///
/// A failed switch and a failed save are STICKY: the folder or the database
/// needs fixing outside the toast before the action can run again. The other
/// refusals are plain errors, because picking again from a fresh list is the
/// whole fix.
pub(crate) fn change_base_final(project_name: &str, outcome: &ChangeBaseOutcome) -> Final {
    match outcome {
        ChangeBaseOutcome::Changed {
            branch,
            folder_was_on_it,
            base,
        } => match base.change_base_save_failure_message(project_name, branch) {
            Some(message) => Final::error(message).sticky(),
            None => Final::info(change_base_branch_message(
                project_name,
                branch,
                if *folder_was_on_it {
                    FolderOnBranch::Already
                } else {
                    FolderOnBranch::CheckedOut
                },
                base,
            )),
        },
        ChangeBaseOutcome::Refused {
            branch,
            failure,
            repo_path,
        } => change_base_refusal_final(project_name, branch, failure, repo_path),
    }
}

/// The final for a "Change base branch" the worker refused: the folder or
/// its branches could not be read, or `branch` cannot become the base.
fn change_base_refusal_final(
    project_name: &str,
    branch: &str,
    failure: &crate::base_branch::BaseBranchChangeFailure,
    repo_path: &str,
) -> Final {
    use crate::base_branch::BaseBranchChangeFailure;
    match failure {
        BaseBranchChangeFailure::FolderMissing => {
            Final::error(change_base_branch_path_missing_message(project_name))
        }
        BaseBranchChangeFailure::ListFailed(reason) => Final::error(status_text![
            "Couldn't list the branches of project ",
            q(project_name),
            format!(" to change its base branch: {reason}")
        ]),
        BaseBranchChangeFailure::NotListed => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": no local branch or branch on origin has that name any more. Open the \
         branch list again and pick from what is there now."
        ]),
        // Every way out offered here frees the branch AND keeps it: the
        // user wants that branch as the base, and both delete dialogs tick
        // their branch box by default for a branch dux made. Each holder
        // gets the one way out that works for it, through dux's own
        // confirmed dialogs, never a worktree removed by hand.
        BaseBranchChangeFailure::Held { holder, by } => {
            branch_held_final(project_name, branch, holder, by)
        }
        BaseBranchChangeFailure::SwitchFailed(_) => Final::error(status_text![
            "Couldn't check out ",
            q(branch),
            " in ",
            n(repo_path),
            ". Resolve in your terminal and retry."
        ])
        .sticky(),
    }
}

/// The refusal when `branch` is checked out somewhere else, with the one way
/// out that works for whoever holds it.
fn branch_held_final(
    project_name: &str,
    branch: &str,
    holder: &std::path::Path,
    by: &crate::base_branch::BranchHolder,
) -> Final {
    use crate::base_branch::BranchHolder;
    match by {
        BranchHolder::Agent(agent) => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": the worktree of agent ",
            q(agent),
            " has it checked out, and git checks a branch out in one place at a time. \
         Pick another branch, or delete agent ",
            q(agent),
            " together with its worktree but keep its branch: in the delete dialog, \
         tick the box that deletes the worktree and untick the one that also \
         deletes the branch."
        ]),
        BranchHolder::SharedAgentWorktree(agents) => {
            let mut text = status_text![
                "Can't change the base branch of project ",
                q(project_name),
                " to ",
                q(branch),
                ": the worktree agents "
            ];
            push_quoted_list(&mut text, agents);
            text.push(
                " share has it checked out, and git checks a branch out in one place at \
             a time. Pick another branch, or delete every one of those agents, the \
             last of them together with the worktree but keeping its branch: in that \
             last delete dialog, tick the box that deletes the worktree and untick \
             the one that also deletes the branch.",
            );
            Final::error(text)
        }
        BranchHolder::MissingWorktree => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": git still counts it as checked out in the worktree at ",
            n(holder.display().to_string()),
            ", whose folder is gone, and git checks a branch out in one place at a \
         time. Pick another branch, or make git forget that one worktree, keeping \
         the branch, by running ",
            n("git worktree remove"),
            " with that path in the project folder."
        ]),
        BranchHolder::UnreadableWorktree => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": it is checked out in the worktree at ",
            n(holder.display().to_string()),
            ", and dux could not look at that folder to say whose it is. Pick another \
         branch, or fix access to that folder and try again."
        ]),
        BranchHolder::UnheldManagedWorktree => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": it is checked out in the worktree at ",
            n(holder.display().to_string()),
            ", which no agent holds, and git checks a branch out in one place at a \
         time. Pick another branch, or remove that worktree in the project's \
         worktree manager but keep its branch: untick the box that also deletes \
         the branch."
        ]),
        BranchHolder::StandaloneAgent(agent) => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": the folder of standalone agent ",
            q(agent),
            " has it checked out, and git checks a branch out in one place at a time. \
         Pick another branch, or switch that folder to another branch first: \
         deleting a standalone agent leaves its folder where it is."
        ]),
        BranchHolder::OtherWorktree => Final::error(status_text![
            "Can't change the base branch of project ",
            q(project_name),
            " to ",
            q(branch),
            ": it is checked out in the worktree at ",
            n(holder.display().to_string()),
            ", which dux does not manage, and git checks a branch out in one place \
         at a time. Pick another branch, or switch that worktree to another branch \
         first."
        ]),
    }
}

/// The confirmation for a finished "Change base branch". Both surfaces print
/// exactly this: the checkout sentence, the base's move said out loud when it
/// moved, and a sentence of its own when nothing needed to change at all.
pub(crate) fn change_base_branch_message(
    project_name: &str,
    branch: &str,
    folder: FolderOnBranch,
    base: &ProjectBaseAdoption,
) -> StatusText {
    if folder == FolderOnBranch::Already && !base.moved() {
        return status_text![
            "Project ",
            q(project_name),
            " already branches from ",
            q(branch),
            ", and its folder is on it."
        ];
    }
    checkout_default_branch_message(project_name, branch, base)
}

/// Whether a project's folder was on the branch a change made its base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FolderOnBranch {
    /// The folder was already on it, so nothing was checked out.
    Already,
    /// The change checked it out.
    CheckedOut,
}

/// The refusal for a "Change base branch" on a project whose folder is gone,
/// from the engine and from the web's branch listing alike (which relay its
/// plain spelling, [`StatusText::message`], as an error body).
pub fn change_base_branch_path_missing_message(project_name: &str) -> StatusText {
    status_text![
        "Cannot change base branch: path not found for ",
        q(project_name)
    ]
}

/// The busy while a "Change base branch" runs.
pub(crate) fn change_base_branch_busy_message(project_name: &str, branch: &str) -> StatusText {
    status_text![
        "Changing the base branch of project ",
        q(project_name),
        " to ",
        q(branch),
        "..."
    ]
}

/// The confirmation for a finished "check out the default branch" on an
/// existing project. Both surfaces print exactly this. The base only lives in
/// the project info, so a move is said out loud rather than left to be noticed.
pub fn checkout_default_branch_message(
    project_name: &str,
    target_branch: &str,
    base: &ProjectBaseAdoption,
) -> StatusText {
    status_text![
        "Checked out ",
        q(target_branch),
        " for project ",
        q(project_name),
        ".",
        base_moved_suffix(target_branch, base)
    ]
}

/// The confirmation when the folder was already on the default branch, so no
/// checkout ran. Both surfaces print exactly this.
pub(crate) fn already_on_default_branch_message(
    project_name: &str,
    current_branch: &str,
    base: &ProjectBaseAdoption,
) -> StatusText {
    status_text![
        "Project ",
        q(project_name),
        " is already on the leading branch ",
        q(current_branch),
        ".",
        base_moved_suffix(current_branch, base)
    ]
}

/// The body of the "check out the default branch?" confirmation both surfaces
/// show before anything runs. `stored_base` is the branch new worktrees start
/// from today; the default itself is only known once dux looks, so it is named
/// generically. The browser prints the same words (`lib/checkoutDefaultBranch.ts`).
pub fn checkout_default_branch_confirm_body(
    project_name: &str,
    stored_base: Option<&str>,
) -> String {
    checkout_default_branch_confirm_prose(project_name, stored_base).plain()
}

/// [`checkout_default_branch_confirm_body`] as prose, the project and its base
/// marked so each surface draws them as chips. Pinned against the browser's
/// `checkoutDefaultBranchProse` by `tests/fixtures/prose_cross_language.json`.
pub fn checkout_default_branch_confirm_prose(
    project_name: &str,
    stored_base: Option<&str>,
) -> crate::prose::Prose {
    let lead = crate::prose::Prose::new()
        .text("This switches the source checkout for ")
        .quoted(project_name)
        .text(" back to its default branch, moving HEAD in the shared repository.");
    match stored_base {
        Some(base) => lead
            .text(" New worktrees branch from ")
            .quoted(base)
            .text(" now. After the checkout, they branch from the default branch."),
        None => lead.text(" After the checkout, new worktrees branch from the default branch."),
    }
}

/// The body of the "change base branch?" confirmation both surfaces show
/// before anything runs: the folder switches to `to`, and new worktrees branch
/// from `to` afterwards instead of `from`, the base recorded today (`None`,
/// or empty, when the project has none yet). The project and both branches are chips.
/// Pinned against the browser's `changeBaseBranchProse`
/// (`lib/changeBaseBranch.ts`) by `tests/fixtures/prose_cross_language.json`.
pub fn change_base_branch_confirm_prose(
    project_name: &str,
    from: Option<&str>,
    to: &str,
) -> crate::prose::Prose {
    let lead = crate::prose::Prose::new()
        .text("This switches the source checkout for ")
        .quoted(project_name)
        .text(" to ")
        .quoted(to)
        .text(", moving HEAD in the shared repository.");
    // An empty recorded base is no base, as the browser reads it.
    match from.filter(|from| !from.is_empty()) {
        Some(from) if from == to => lead
            .text(" New worktrees already branch from ")
            .quoted(to)
            .text(", and still will after the switch."),
        Some(from) => lead
            .text(" New worktrees branch from ")
            .quoted(from)
            .text(" now. After the switch, they branch from ")
            .quoted(to)
            .text("."),
        None => lead
            .text(
                " The project has no base branch recorded yet. After the switch, new worktrees \
                 branch from ",
            )
            .quoted(to)
            .text("."),
    }
}

/// The refusal when an operation that switches the project folder's branch is
/// already running there (see [`ProjectFolderAction`]), naming the running one:
/// an ordinary warning, because waiting is all it asks. Both surfaces print it.
pub(crate) fn project_folder_busy_message(
    project_name: &str,
    running: ProjectFolderAction,
) -> StatusText {
    status_text![
        format!("dux is already {} for project ", running.running_phrase()),
        q(project_name),
        ". Wait for it to finish; its result will say where the project's worktrees branch from."
    ]
}

/// The status line after the confirmation is dismissed: nothing ran, and the
/// base is where it was.
pub fn checkout_default_branch_cancelled_message(
    project_name: &str,
    stored_base: Option<&str>,
) -> StatusText {
    let lead = status_text![
        "Cancelled checking out the default branch for project ",
        q(project_name),
        ". Nothing was checked out"
    ];
    if let Some(base) = stored_base {
        status_text![lead, ", and new worktrees still branch from ", q(base), "."]
    } else {
        status_text![lead, ", and the project's base branch is unchanged."]
    }
}

/// The status line after the confirmation is dismissed for a project that was
/// removed from dux while the dialog was open: there is no base left to name.
pub fn checkout_default_branch_cancelled_project_gone_message(project_name: &str) -> StatusText {
    status_text![
        "Cancelled checking out the default branch for project ",
        q(project_name),
        ". The project has been removed from dux since the dialog opened, so there is nothing \
         to check out."
    ]
}

/// The refusal when the confirmation is accepted for a project that was
/// removed from dux while the dialog was open.
pub fn checkout_default_branch_project_gone_message(project_name: &str) -> StatusText {
    status_text![
        "Project ",
        q(project_name),
        " is gone, so there was no default branch to check out."
    ]
}

fn base_moved_suffix(branch: &str, base: &ProjectBaseAdoption) -> StatusText {
    if base.moved() {
        status_text![" New worktrees branch from ", q(branch), " now."]
    } else {
        StatusText::new()
    }
}

/// Handler-computed outcome for the web add-project "Check Out & Add" op.
#[derive(Debug)]
pub enum WebAddProjectOutcome {
    /// The switch and the inline project-add both succeeded; `status_message` is
    /// the combined "Checked out X and added project Y" line.
    Added {
        /// The combined line.
        status_message: StatusText,
    },
    /// The `git switch` failed before the add ran.
    SwitchFailed {
        /// The branch the switch was for.
        target_branch: String,
        /// The checkout the switch ran in.
        repo_path: String,
    },
    /// The switch succeeded but the inline add was rolled back; `message` is the
    /// already-formatted failure line.
    AddFailed {
        /// The failure line.
        message: StatusText,
    },
}

/// Handler-computed outcome for the web new-agent-from-PR lookup op.
#[derive(Debug)]
pub enum WebPrLookupOutcome {
    /// The lookup resolved and the create dispatch took over (its busy, keyed by
    /// the shared create op's opaque id, now owns the spinner), so this op's busy
    /// is cleared with no message.
    HandedOff,
    /// The lookup failed; `message` is the already-formatted error line.
    Failed {
        /// The error line.
        message: StatusText,
    },
}

/// Handler-computed outcome for a manual PR-attach op (both surfaces).
#[derive(Debug)]
pub enum PrAttachOutcome {
    /// The lookup resolved and the pin was applied; `message` is the
    /// already-formatted confirmation from [`Engine::apply_pr_attach`].
    Attached {
        /// The confirmation.
        message: StatusText,
    },
    /// The lookup failed or applying the pin failed; `message` is the
    /// already-formatted error line.
    Failed {
        /// The error line.
        message: StatusText,
    },
    /// The agent the lookup was for is gone by the time the answer landed.
    /// There is nothing to attach it to and nothing on either surface the
    /// sentence could be about, so the operation ends with its spinner retired
    /// and no message at all.
    AgentGone,
}

/// The one mapping from a manual PR-attach outcome to the status the surfaces
/// show. Shared by the dispatch site and the tests so a fourth outcome cannot
/// be given a different ending in one of them.
pub(crate) fn pr_attach_final(outcome: &PrAttachOutcome) -> Final {
    match outcome {
        PrAttachOutcome::Attached { message } => Final::info(message.clone()),
        PrAttachOutcome::Failed { message } => Final::error(message.clone()),
        PrAttachOutcome::AgentGone => Final::Clear,
    }
}

/// How recently an agent must have emitted PTY output to count as actively
/// streaming ("working"). Shared by the TUI spinner and the web `ViewModel` so
/// both surfaces use an identical window.
///
/// This is a *hysteresis* window, not a precise timestamp exposure: the
/// `working` boolean stays stable while an agent streams steadily, so the
/// change-only `ViewModel` watch channel only pushes on transitions (idle→working
/// and working→idle), never on every byte. See [`crate::viewmodel::SessionView`].
pub const AGENT_STREAMING_WINDOW: Duration = Duration::from_secs(1);

/// How long after the user forwards keystrokes to an agent's PTY the
/// streaming/"working" indicator stays suppressed. The terminal echoes the
/// user's own typing straight back as PTY output, so without this the act of
/// typing reads as the agent producing output (see [`AGENT_STREAMING_WINDOW`]).
/// The window is slightly longer than the output hysteresis so the trailing
/// echo of the last keystroke fully ages out before the indicator can return;
/// genuine agent output continuing past it re-lights the indicator on the next
/// tick. Shared by the TUI spinner and the web `ViewModel` through
/// [`Engine::is_agent_streaming`].
pub(crate) const AGENT_INPUT_SUPPRESSION_WINDOW: Duration = Duration::from_millis(1250);

/// How long after a WHEEL notch is forwarded to a PTY the output-activity
/// heuristic stays suppressed for it. A child with mouse reporting on repaints
/// its whole grid in response, and that repaint is output the USER caused, not
/// work the agent started, so reading it as "working" lights the indicator for
/// the entire time somebody scrolls. While this window is open the working
/// decision defers to the agent's own `OSC 9;4` progress report instead (see
/// [`Engine::is_agent_streaming`]).
///
/// Only some providers can answer that deferral; the ones that do not leave a
/// genuinely busy agent reading idle for the length of this window, which is the
/// price of not lighting the indicator every time somebody scrolls an idle one.
///
/// Same length as [`AGENT_INPUT_SUPPRESSION_WINDOW`] and for the same reason: it
/// must comfortably outlast the trailing repaint of the last notch, while a
/// scroll that has stopped hands the heuristic back promptly.
pub(crate) const POINTER_REPAINT_WINDOW: Duration = Duration::from_millis(1250);

/// The same suppression after a BUTTON press or release (a click, a phone tap,
/// the start or end of a selection drag), and deliberately much shorter than
/// [`POINTER_REPAINT_WINDOW`].
///
/// A scroll is continuous: notches keep arriving and the child keeps repainting,
/// so its window has to outlast the gap between notches. A click is one
/// discrete act that causes one repaint and is over. It is also the gesture
/// most likely to START work (clicking a menu entry, confirming a prompt), and
/// a user who clicks and then watches for the Working cue should see it appear
/// promptly rather than after more than a second of a blank row. Half a second
/// covers the repaint a click provokes with room to spare while keeping that
/// wait short. Wall-clock.
pub(crate) const POINTER_CLICK_REPAINT_WINDOW: Duration = Duration::from_millis(500);

/// How long a forwarded pointer report suppresses the output-activity
/// heuristic, or `None` if it suppresses nothing at all.
///
/// MOTION suppresses nothing: a move is not a discrete user action, an app
/// using any-event tracking (DECSET 1003) emits one for every cell the pointer
/// crosses, and arming a window on each of them would keep a genuinely busy
/// agent reading idle for as long as somebody drifted the mouse across its
/// pane. It is easy to reverse if it proves wrong.
///
/// Pure, so both surfaces and the tests agree without an engine.
pub fn pointer_suppression_window(report: crate::pty::PointerReport) -> Option<Duration> {
    match report {
        crate::pty::PointerReport::Wheel => Some(POINTER_REPAINT_WINDOW),
        crate::pty::PointerReport::Button => Some(POINTER_CLICK_REPAINT_WINDOW),
        crate::pty::PointerReport::Motion => None,
    }
}

/// A forwarded pointer report: when it reached the PTY, and for how long it
/// suppresses the working inference. The window travels with the stamp because
/// a wheel notch and a click suppress for different lengths of time and the
/// map holds both kinds (see [`pointer_suppression_window`]).
#[derive(Debug, Clone, Copy)]
pub struct PointerStamp {
    /// When the report was forwarded.
    pub at: Instant,
    /// How long from `at` the suppression lasts.
    pub window: Duration,
}

impl PointerStamp {
    /// Whether the suppression this stamp armed is still in force.
    pub fn is_fresh(&self) -> bool {
        self.at.elapsed() < self.window
    }
}

/// How long an `OSC 9;4` progress report stays authoritative for the "working"
/// indicator before [`Engine::is_agent_streaming`] falls back to the
/// output-activity heuristic. Agents that emit progress (e.g. Claude Code)
/// stream it many times a second while busy, so any real gap this long means the
/// report channel has gone quiet and the heuristic should take over. This also
/// bounds how long a crashed agent's last "working" report can linger before the
/// spinner settles. Wall-clock.
pub(crate) const PROGRESS_AUTHORITY_WINDOW: Duration = Duration::from_secs(10);

/// How long after the user last looked at a tab (TUI focus, web PTY subscribe)
/// an attention signal on that tab stays suppressed/cleared. Must comfortably
/// exceed a surface's tick cadence so continuously viewing a tab keeps its
/// attention flag from ever rising. Typing suppression is separate
/// ([`AGENT_INPUT_SUPPRESSION_WINDOW`]). Wall-clock.
pub(crate) const ATTENTION_ENGAGED_WINDOW: Duration = Duration::from_secs(3);

/// Whether the user is currently "engaged" with a tab and so should not be
/// nagged about it: they either looked at it within [`ATTENTION_ENGAGED_WINDOW`]
/// (`viewed`) or typed into it within [`AGENT_INPUT_SUPPRESSION_WINDOW`]
/// (`typed`). A free function so [`Engine::poll_agent_signals`] can call it while
/// holding a disjoint mutable borrow of `needs_attention`, and so the windowing
/// is unit-testable without a live PTY.
fn attention_engaged(
    viewed: &HashMap<TabId, Instant>,
    // `pty_input` spans the whole PTY keyspace (tabs AND companion terminals),
    // so it stays string-keyed and is probed with the tab id's raw string.
    typed: &HashMap<String, Instant>,
    tab_id: &TabIdRef,
    now: Instant,
) -> bool {
    viewed
        .get(tab_id)
        .is_some_and(|t| now.duration_since(*t) < ATTENTION_ENGAGED_WINDOW)
        || typed
            .get(tab_id.as_str())
            .is_some_and(|t| now.duration_since(*t) < AGENT_INPUT_SUPPRESSION_WINDOW)
}

/// The pure per-tick attention decision behind [`Engine::poll_agent_signals`].
/// Given the tabs whose attention signal fired this tick (`fired`, already gated by the
/// `attention_on_bell` preference at drain time), whether the feature is enabled,
/// and an `engaged` predicate, it updates `needs_attention` in place:
///
/// - Feature off: clear everything (never accumulate; drop anything left over
///   from before a runtime toggle).
/// - Otherwise: clear the flag on any tab the user is now engaged with, then set
///   it for each freshly-fired tab the user is NOT engaged with. Each outcome is
///   logged at debug level so the whole pipeline is diagnosable from `dux.log`
///   without adding default-level noise.
fn apply_attention_decision(
    needs_attention: &mut HashSet<TabId>,
    fired: &[TabId],
    indicator: AttentionIndicator,
    engaged: impl Fn(&TabIdRef) -> bool,
) {
    if indicator == crate::engine::AttentionIndicator::Off {
        needs_attention.clear();
        return;
    }
    // Looking at (or typing into) a tab clears its flag.
    needs_attention.retain(|tab| !engaged(tab));
    // A newly-fired signal sets the flag unless the user is engaged with it.
    for tab in fired {
        if engaged(tab) {
            crate::logger::debug(&format!(
                "attention signal for tab {tab} suppressed: user is engaged"
            ));
        } else {
            crate::logger::debug(&format!("attention flagged for tab {tab}"));
            needs_attention.insert(tab.clone());
        }
    }
}

/// Whether the attention indicator is switched on (`[ui] attention_indicator`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttentionIndicator {
    On,
    Off,
}

/// How [`Engine::take_host_passthrough`] hands the captured sequences on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassthroughWrap {
    /// Wrapped in a tmux passthrough envelope, for the tmux dux runs under.
    Tmux,
    /// As captured.
    Plain,
}

/// How [`Engine::reconnect_plan`] starts an agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectMode {
    /// Reconnect, refusing while its provider is live, resuming when it can.
    Normal,
    /// Kill whatever runs and start fresh.
    Force,
}

pub use crate::gh::GithubIntegration;

/// Who asks `gh` again for the answer a config reload owes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GhReprobe {
    /// This apply asks.
    Now,
    /// The surface's own apply, which runs next, asks.
    LeftToSurface,
}

/// How often [`Engine::refresh_terminal_foregrounds`] actually probes companion
/// terminals for their foreground command. Calls more frequent than this are
/// no-ops, so every surface can invoke the refresh once per (sub-second) tick
/// and still get the same ~2s cadence. Wall-clock, not tick counts.
pub(crate) const FOREGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// How long an entry in [`Engine::created_session_by_op`] stays addressable by a
/// REST create handler before it is pruned. Comfortably longer than the longest
/// create-await window (the from-PR path waits up to 60s) so a slow create still
/// resolves, but short enough that the map self-trims on a long-running server.
pub(crate) const CREATED_SESSION_TTL: Duration = Duration::from_secs(120);

/// The distinctive phrase every "an attach is already resolving for this
/// agent" refusal carries. The engine is the authority on the refusal; the
/// surfaces match on this phrase to classify it (the web REST routes turn it
/// into a `409 CONFLICT`, the way they classify "unknown session" as a `404`),
/// so it lives here rather than being retyped per surface.
pub const PR_ATTACH_IN_FLIGHT_MARKER: &str = "already being attached";

/// The refusal a session's pull-request operations give while a manual attach
/// is still resolving for it. Actionable on purpose: the wait is bounded,
/// because every attach ends in a success or a failure that unblocks the
/// agent.
pub(crate) fn pr_attach_in_flight_message(agent_name: &str) -> String {
    format!(
        "A pull request is {PR_ATTACH_IN_FLIGHT_MARKER} to agent \"{agent_name}\". Wait for \
         that attach to finish or fail, then try again."
    )
}

/// What git dux may do for one agent, resolved in a single engine round trip so
/// a route cannot ask half the question and act on the other half.
///
/// The three-way split IS the design: the branch-identity features (push, pull,
/// fork, pull requests, branch rename, provenance, the worktree manager) are
/// AGENT driven and never exist for a standalone agent whatever its folder
/// contains, while the changes panel is FOLDER driven and works whenever the
/// folder is itself a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionGitAccess {
    /// A managed working copy: the whole git surface, as always.
    Full {
        /// The working copy.
        worktree: PathBuf,
    },
    /// A managed working copy whose directory is gone from disk. Its own answer
    /// rather than an error every poll cycle: there is no directory to run git
    /// in, so the panel is quiet and says so, and the way out is to recreate the
    /// working copy at the same path.
    WorkingCopyMissing {
        /// Where the working copy was, and where it is recreated.
        worktree: PathBuf,
    },
    /// A standalone agent whose folder IS a repository's top level: the changes
    /// panel works here exactly as anywhere, and nothing branch-shaped exists.
    ChangesOnly {
        /// The agent's folder.
        directory: PathBuf,
    },
    /// A standalone agent with no repository to work in: no branch features and
    /// a quiet changes region. `quiet_reason` says why, in the user's terms,
    /// and never "the repository is busy".
    NoRepository {
        /// The agent's folder.
        directory: PathBuf,
        /// The sentence the quiet changes region shows.
        quiet_reason: String,
    },
}

impl SessionGitAccess {
    /// The directory this agent occupies, whichever answer applies.
    pub fn directory(&self) -> &Path {
        match self {
            Self::Full { worktree } | Self::WorkingCopyMissing { worktree } => worktree,
            Self::ChangesOnly { directory } | Self::NoRepository { directory, .. } => directory,
        }
    }

    /// Whether the changes panel shows a real repository view.
    pub fn changes_panel_works(&self) -> bool {
        match self {
            Self::Full { .. } | Self::ChangesOnly { .. } => true,
            Self::WorkingCopyMissing { .. } | Self::NoRepository { .. } => false,
        }
    }

    /// Whether staging, unstaging, discarding and committing are allowed.
    /// Identical to [`Self::changes_panel_works`] today and kept as its own
    /// question because they are different ones: a future read-only repository
    /// view would show files it must not let you stage.
    pub fn mutations_allowed(&self) -> bool {
        match self {
            Self::Full { .. } | Self::ChangesOnly { .. } => true,
            Self::WorkingCopyMissing { .. } | Self::NoRepository { .. } => false,
        }
    }

    /// Whether the branch-identity features exist for this agent.
    pub fn supports_branch_git(&self) -> bool {
        match self {
            Self::Full { .. }
            // A managed agent keeps its branch identity when the directory
            // goes: the branch is still in the repository, which is exactly what
            // makes recreating the working copy possible. What the FEATURES do
            // about a missing directory is their own refusal, not this gate's.
            | Self::WorkingCopyMissing { .. } => true,
            Self::ChangesOnly { .. } | Self::NoRepository { .. } => false,
        }
    }

    /// Why the changes region is quiet, or `None` when it is not.
    pub fn quiet_reason(&self) -> Option<String> {
        match self {
            Self::Full { .. } | Self::ChangesOnly { .. } => None,
            Self::WorkingCopyMissing { worktree } => {
                Some(crate::working_copy::missing_working_copy_reason(worktree))
            }
            Self::NoRepository { quiet_reason, .. } => Some(quiet_reason.clone()),
        }
    }

    /// Whether this agent's working copy is gone from disk, which is the one
    /// state the recreate action exists for.
    pub fn working_copy_missing(&self) -> bool {
        matches!(self, Self::WorkingCopyMissing { .. })
    }
}

/// The refusal every branch-identity git feature gives for a standalone agent.
///
/// Purposeful, not accidental: hiding a button is not an answer when the same
/// action is an HTTP route and a palette command, so the refusal has to be a
/// sentence that explains the shape of the thing rather than a git error about
/// a repository nobody named. `feature` names the action in the user's terms
/// ("push", "attach a pull request", "fork"), and `remedy` says what to do
/// instead, because "no" with no way forward is where a user gets stuck.
pub(crate) fn standalone_agent_refusal(agent_name: &str, feature: &str, remedy: &str) -> String {
    format!(
        "Agent \"{agent_name}\" is a standalone agent: it runs in a folder you chose and has \
         no branch of its own, so there is nothing to {feature}. {remedy}"
    )
}

/// The remedy sentence shared by the branch-identity refusals: adding the
/// folder as a project is the shape dux is built for, and it brings the branch
/// features (and tabs) along.
pub const STANDALONE_ADD_AS_PROJECT_REMEDY: &str =
    "Add its folder as a project if you want dux to manage branches and worktrees for it.";

/// Minimum spacing between per-session PR checks for the background triggers
/// (agent create, agent exit, a branch rename or drift). Guards against a burst of triggers spawning
/// concurrent `gh` calls for the same session.
pub const PR_CHECK_MIN_INTERVAL: Duration = Duration::from_secs(10);

/// How long after a failed read of the stored pull-request preferences (hidden
/// pull requests and their order) dux reads them again. Until a read succeeds
/// no pull request is added to an agent, so a hidden one cannot reappear.
const PR_PREFS_RETRY: Duration = Duration::from_secs(60);

/// Tighter debounce for foreground-focus PR checks (switching to / activating an
/// agent in the TUI, opening its PTY on the web) so a freshly-focused agent shows
/// current data even if no other trigger checked it recently, without letting
/// focus-thrash hammer `gh`.
pub(crate) const PR_FOREGROUND_DEBOUNCE: Duration = Duration::from_secs(3);

/// Correlation key for the "GitHub API quota low / recovered" status so the
/// warning and its eventual recovery/clear replace the same entry.
const PR_QUOTA_STATUS_KEY: &str = "pr-quota";

/// How long to pause a host's PR checks after a hard `gh` failure (spawn error,
/// timeout, or an unparseable response), the case the quota-number backoff can't
/// see. Short, since a transient network/`gh` error usually clears quickly.
const PR_HARD_FAILURE_BACKOFF_SECS: u64 = 60;

/// How long to pause a host's PR checks when GitHub is rate-limiting us but we
/// have no `resetAt` to time it precisely. Longer than a transient error, since a
/// (secondary) rate limit takes a while to clear and re-hitting it just extends it.
const PR_RATE_LIMIT_BACKOFF_SECS: u64 = 300;

/// One per-host pull-request pause notice: how long the host is left alone, and
/// the status both surfaces raise for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrPauseNotice {
    pub pause: Duration,
    pub tone: crate::statusline::StatusTone,
    pub message: StatusText,
}

/// Decide whether a host's sync signal pauses its pull-request checks, and how
/// to say so. Priority: approaching the GraphQL points limit (the reset time is
/// known) is an info, because dux is budgeting rather than failing; GitHub
/// rate-limiting us (a 403 or secondary limit, checked on its own so a healthy
/// host cannot mask it) and a plain network or gh failure are warnings, because
/// pull-request state has stopped updating; a healthy host pauses nothing.
/// Every tone self-dismisses on both surfaces, so a warning here never sits on
/// screen once the pause is over. Messages carry no markup: a toast and the
/// status line both show them verbatim.
pub(crate) fn pr_pause_notice(
    sig: &crate::gh::HostSignal,
    now: chrono::DateTime<Utc>,
) -> Option<PrPauseNotice> {
    use crate::statusline::StatusTone;
    if let Some(r) = sig
        .rate
        .as_ref()
        .filter(|r| r.remaining < crate::gh::RATE_LIMIT_BACKOFF_FLOOR)
    {
        let secs_until = r.reset_at.map_or(PR_RATE_LIMIT_BACKOFF_SECS, |t| {
            u64::try_from((t - now).num_seconds().clamp(0, 3600))
                .expect("clamped to a non-negative number of seconds")
        });
        let when = r.reset_at.map_or_default(|t| {
            format!(
                " around {}",
                t.with_timezone(&chrono::Local).format("%H:%M")
            )
        });
        return Some(PrPauseNotice {
            pause: Duration::from_secs(secs_until),
            tone: StatusTone::Info,
            message: crate::status_text![
                "GitHub's API rate limit for ",
                n(sig.host),
                format!(
                    " is nearly used up ({} points left). dux \
                 paused PR status checks; they resume automatically{}.",
                    r.remaining, when
                )
            ],
        });
    }
    if sig.rate_limited {
        return Some(PrPauseNotice {
            pause: Duration::from_secs(PR_RATE_LIMIT_BACKOFF_SECS),
            tone: StatusTone::Warning,
            message: crate::status_text![
                "GitHub is rate-limiting API requests on ",
                n(sig.host),
                ". dux paused PR status checks; \
                 they resume automatically once the limit clears."
            ],
        });
    }
    if sig.hard_failed {
        return Some(PrPauseNotice {
            pause: Duration::from_secs(PR_HARD_FAILURE_BACKOFF_SECS),
            tone: StatusTone::Warning,
            message: crate::status_text![
                "dux could not reach GitHub for PR status on ",
                n(sig.host),
                " (a network or gh error); \
                 it will retry shortly."
            ],
        });
    }
    None
}

/// The PR-sync loop sleeps in slices of this length so a disable or an interval
/// change is observed within a few seconds rather than after a full (up to
/// multi-hour) interval elapses.
const PR_SYNC_SLICE_SECS: u64 = 3;

/// Default sleep granularity of the branch-sync wait, for the same reason as
/// [`PR_SYNC_SLICE_SECS`]: a retuned or disabled interval must be observed in a
/// few seconds, not after a full one.
pub(crate) const BRANCH_SYNC_SLICE_MS: u64 = 3_000;

/// The branch-sync wait's tunable granularity and its progress counter.
///
/// `slice_ms` is the sleep granularity; `waits_started` counts waits the loop
/// has begun. Both exist so a test can shrink the slice and then retune only
/// once the loop is provably waiting on the old interval, which is the whole
/// claim: a running loop adopts a new interval mid-wait.
#[derive(Debug)]
pub struct BranchSyncWait {
    pub(crate) slice_ms: AtomicU64,
    pub(crate) waits_started: AtomicU64,
    /// Agents whose branch history failed to save: the loop forgets where it
    /// stopped reading their HEAD reflog, so the next pass reads it again.
    pub(crate) history_rescan: Mutex<std::collections::HashSet<String>>,
}

impl Default for BranchSyncWait {
    fn default() -> Self {
        Self {
            slice_ms: AtomicU64::new(BRANCH_SYNC_SLICE_MS),
            waits_started: AtomicU64::new(0),
            history_rescan: Mutex::new(std::collections::HashSet::new()),
        }
    }
}

/// What the branch-sync loop naps for while its interval is `0`.
const BRANCH_SYNC_IDLE_NAP_SECS: u64 = 60;

/// How long one branch-sync wait lasts. A `0` interval naps instead of ending
/// the thread, so a later retune to N is picked up by this same loop.
fn branch_sync_nap_secs(interval_secs: u64) -> u64 {
    if interval_secs == 0 {
        BRANCH_SYNC_IDLE_NAP_SECS
    } else {
        interval_secs
    }
}

/// Whether a completed branch-sync wait ends in a sweep or in another nap.
fn branch_sync_should_poll(interval_secs: u64) -> bool {
    interval_secs != 0
}

/// Rewrite an absolute path under the user's home directory to the portable
/// `$HOME/...` form so config.toml stays machine-independent (project
/// config is portable desired state). Paths outside `$HOME`, or when
/// the home directory cannot be resolved, are returned unchanged. `expand_path`
/// is the inverse applied on load. Mirrors the TUI's `portable_project_path` so
/// both surfaces write identical config regardless of which one added the project.
pub(crate) fn portable_project_path(path: &str) -> String {
    let Some(home) = home::home_dir() else {
        return path.to_string();
    };
    match std::path::Path::new(path).strip_prefix(&home) {
        Ok(relative) => {
            let relative = relative.to_string_lossy();
            if relative.is_empty() {
                "$HOME".to_string()
            } else {
                format!("$HOME/{relative}")
            }
        }
        Err(_) => path.to_string(),
    }
}

/// Write one project change to the session database, on the
/// project-persistence worker.
fn write_project_action(
    store: &SessionStore,
    action: &ProjectPersistenceAction,
) -> anyhow::Result<()> {
    match action {
        ProjectPersistenceAction::Add { project, .. } => {
            store.upsert_project(&ProjectConfig {
                id: project.id.clone(),
                path: project.path.clone(),
                name: Some(project.name.clone()),
                default_provider: project
                    .explicit_default_provider
                    .as_ref()
                    .map(|provider| provider.as_str().to_string()),
                leading_branch: project.leading_branch.clone(),
                auto_reopen_agents: project.auto_reopen_agents,
                startup_command: project.startup_command.clone(),
                env: project.env.clone(),
            })?;
        }
        ProjectPersistenceAction::Remove { project_id, .. }
        | ProjectPersistenceAction::Delete { project_id, .. } => {
            store.delete_project(project_id)?;
        }
        ProjectPersistenceAction::UpdateDefaultProvider {
            project_id,
            provider,
            ..
        } => {
            store.update_project_default_provider(
                project_id,
                provider.as_ref().map(super::model::ProviderKind::as_str),
            )?;
        }
        ProjectPersistenceAction::UpdateAutoReopen {
            project_id,
            auto_reopen_agents,
            ..
        } => {
            store.update_project_auto_reopen(project_id, *auto_reopen_agents)?;
        }
        ProjectPersistenceAction::UpdateStartupCommand {
            project_id,
            startup_command,
            ..
        } => {
            store.update_project_startup_command(project_id, startup_command.as_deref())?;
        }
        ProjectPersistenceAction::UpdateEnv {
            project_id, env, ..
        } => {
            store.update_project_env(project_id, env)?;
        }
    }
    Ok(())
}

/// Map a runtime [`Project`] to a portable [`ProjectConfig`] for config.toml.
/// Uses the same field mapping as the persistence worker's `Add` arm so the
/// on-disk shape stays consistent regardless of which path wrote it. The path is
/// stored in the portable `$HOME/...` form (via [`portable_project_path`]) so the
/// config does not pin an absolute, machine-specific path.
fn project_to_project_config(p: &Project) -> ProjectConfig {
    ProjectConfig {
        id: p.id.clone(),
        path: portable_project_path(&p.path),
        name: Some(p.name.clone()),
        default_provider: p
            .explicit_default_provider
            .as_ref()
            .map(|pk| pk.as_str().to_string()),
        leading_branch: p.leading_branch.clone(),
        auto_reopen_agents: p.auto_reopen_agents,
        startup_command: p.startup_command.clone(),
        env: p.env.clone(),
    }
}

impl Engine {
    /// Mark an operation as in-flight. Returns `true` if it was newly
    /// inserted, `false` if it was already present, or if another operation
    /// that writes a repository into a folder holds the same folder (see
    /// [`InFlightKey::folder_written`]).
    pub fn mark_in_flight(&mut self, key: InFlightKey) -> bool {
        if let Some(folder) = key.folder_written()
            && self
                .in_flight
                .iter()
                .any(|held| held.folder_written() == Some(folder))
        {
            return false;
        }
        self.in_flight.insert(key)
    }

    /// Stop every repository clone running, and any that starts from now on:
    /// dux is quitting. Each one runs in a session of its own, so nothing else
    /// would.
    pub fn stop_clones(&self) {
        self.clones.processes.stop_all();
    }

    /// Clear an in-flight key after a worker's completion event arrives.
    pub fn clear_in_flight(&mut self, key: &InFlightKey) {
        self.in_flight.remove(key);
        if *key == InFlightKey::CreateAgent {
            self.operations.clear_create_guard();
        }
        // A worktree held for this operation is released with its key, so
        // every completion path that clears the key frees the path too.
        self.removal_coordination
            .ops
            .release_owner(&crate::worktree_ops::HoldOwner::InFlight(key.clone()));
    }

    /// Record that the create op `op_id` produced session `session_id` (stamped
    /// now), so a REST create handler holding the op id (returned in
    /// `WireCommandOutcome.created_op_id`) can resolve ITS exact session via
    /// [`Engine::created_session_for_op`] rather than a racy set-difference.
    /// Prunes on insert: entries past [`CREATED_SESSION_TTL`] or whose session no
    /// longer exists are dropped, so the map stays bounded on a long-running
    /// server.
    pub(crate) fn record_created_session(&mut self, op_id: String, session_id: String) {
        let now = Instant::now();
        // Bind disjoint field borrows so the retain closure can read `sessions`
        // while the map is borrowed mutably.
        let sessions = &self.sessions;
        let map = &mut self.created_session_by_op;
        map.retain(|_, (sid, at)| {
            now.saturating_duration_since(*at) < CREATED_SESSION_TTL
                && sessions.iter().any(|s| &s.id == sid)
        });
        // The create's operation record, when a client asked for one, names
        // the agent the create made before its final lands.
        self.operations.note(
            &op_id,
            &crate::operations::OperationNotes {
                created: vec![session_id.clone()],
                ..Default::default()
            },
        );
        // ...and holds it from now until the create finishes, so nothing else
        // changes the agent while it is still coming up.
        self.operations.hold(
            &op_id,
            &crate::operations::Hold::exclusive(InFlightKey::Agent(session_id.clone())),
        );
        map.insert(op_id, (session_id, now));
    }

    /// The session id produced by create op `op_id`, if it has landed and is still
    /// within [`CREATED_SESSION_TTL`]. `None` while the create is still in flight
    /// or after the entry has expired.
    pub fn created_session_for_op(&self, op_id: &str) -> Option<String> {
        let now = Instant::now();
        self.created_session_by_op.get(op_id).and_then(|(sid, at)| {
            (now.saturating_duration_since(*at) < CREATED_SESSION_TTL).then(|| sid.clone())
        })
    }

    /// Whether `cmd`'s handler must be deferred while a `ReloadConfig` barrier is
    /// open, so it re-applies against the freshly-reloaded config rather than
    /// racing it.
    ///
    /// `PersistGlobalEnv` and `UpdateMacros` write `config.toml` through the
    /// engine's config writer. `PersistProject` and `RemoveProject` write SQLite
    /// first and mirror into `config.toml` afterwards, and deferring them is
    /// still correct so that mirror runs against the reloaded project set.
    /// `ReloadConfig` and `RecoverConfig` drive the barrier themselves and are
    /// excluded. Surface-side saves that write `config.toml` without going
    /// through `Engine::config_writer` are covered by neither this deferral nor
    /// the writer's quiesce, so a save from one during a reload is unguarded.
    fn is_config_mutating(cmd: &Command) -> bool {
        matches!(
            cmd,
            Command::PersistGlobalEnv { .. }
                | Command::UpdateMacros { .. }
                | Command::ChangeConfigSet(..)
                | Command::PersistProject { .. }
                | Command::RemoveProject { .. }
                | Command::DeleteProject { .. }
                | Command::ReorderProjects { .. }
        )
    }

    /// Poll each PTY provider for recent data and update the per-agent activity
    /// timestamp used by the streaming/"working" indicator. `take_received_data`
    /// is a consuming read (and suppresses the post-resize redraw burst), so
    /// this must be the only poll site: both the TUI run loop and the web
    /// engine actor call this exactly once per tick, and they never run at the
    /// same time.
    pub fn poll_pty_activity(&mut self) {
        self.prune_operations();
        let now = Instant::now();
        let now_wall = Utc::now();
        // `providers` (and therefore `pty_activity`) is keyed by TAB id, not
        // session id. An agent's own key is whatever `AgentSession::slot_tab_id`
        // points at, never the session id read off the record.
        for (tab_id, provider) in &self.providers {
            if provider.take_received_data() {
                self.pty_activity.insert(tab_id.as_str().to_string(), now);
            }
        }
        // Companion terminals share the same activity map, keyed by their
        // terminal id (`term-N`), which is disjoint from tab ids. Their PtyClient
        // sets `received_data` on visible grid change exactly like an agent's, so
        // the same consuming read drives a terminal's "working" indicator through
        // `is_agent_streaming`.
        for (terminal_id, terminal) in &self.companion_terminals {
            if terminal.client.take_received_data() {
                self.pty_activity.insert(terminal_id.clone(), now);
                self.terminal_activity_at
                    .insert(terminal_id.clone(), now_wall);
            }
        }
        self.report_dropped_pty_input();
    }

    /// Say, on both surfaces, that input to a pty was dropped because its
    /// program stopped reading and its write queue filled. A later drop is said
    /// again once the earlier warning has had its time on screen; with
    /// auto-clear off it never leaves by itself, so it is not said again.
    fn report_dropped_pty_input(&self) {
        let repeat_after = (self.config.ui.status_clear_seconds > 0).then(|| {
            Duration::from_secs(u64::from(self.config.ui.status_clear_seconds))
                * crate::statusline::WARNING_CLEAR_FACTOR
        });
        for (tab_id, provider) in &self.providers {
            if provider.take_input_drop_report(repeat_after) {
                let name = self
                    .owning_session_for_tab(tab_id.as_str())
                    .and_then(|id| self.sessions.iter().find(|s| s.id == id))
                    .map_or_else(|| tab_id.as_str().to_string(), AgentSession::display_label);
                self.post_status(dropped_input_status(tab_id.as_str(), "the agent ", &name));
            }
        }
        for (terminal_id, terminal) in &self.companion_terminals {
            if terminal.client.take_input_drop_report(repeat_after) {
                self.post_status(dropped_input_status(
                    terminal_id,
                    "the terminal ",
                    &terminal.label,
                ));
            }
        }
    }

    /// Refresh the `foreground_cmd` of every companion terminal by probing its
    /// PTY for the currently-running foreground process (`tcgetpgrp` vs the
    /// shell PID, see [`crate::pty::PtyClient::foreground_process_name`]).
    /// Throttled internally by wall-clock: the probe runs at most once per
    /// [`FOREGROUND_REFRESH_INTERVAL`], so callers may invoke this every tick
    /// and any extra calls within the interval are cheap no-ops. Both the TUI
    /// run loop and the web engine actor call this once per tick; they never run
    /// at the same time.
    ///
    /// Returns `true` only when this call actually probed AND a terminal's
    /// `foreground_cmd` changed (the spine's `foreground_cmd` therefore moved).
    /// A throttled no-op, or a probe that found every foreground unchanged,
    /// returns `false`. The web engine actor uses this to bump its spine-change
    /// version only on a real change; the TUI ignores the result.
    pub fn refresh_terminal_foregrounds(&mut self) -> bool {
        let now = Instant::now();
        if let Some(last) = self.last_foreground_refresh
            && now.duration_since(last) < FOREGROUND_REFRESH_INTERVAL
        {
            return false;
        }
        self.last_foreground_refresh = Some(now);
        let mut changed = false;
        for terminal in self.companion_terminals.values_mut() {
            let next = terminal.client.foreground_process_name();
            if next != terminal.foreground_cmd {
                terminal.foreground_cmd = next;
                changed = true;
            }
        }
        changed
    }

    /// Record that the user just forwarded interactive keystrokes to the given
    /// agent's PTY. [`Engine::is_agent_streaming`] treats such input as voiding
    /// the streaming indicator for [`AGENT_INPUT_SUPPRESSION_WINDOW`] so the
    /// terminal echo of the user's own typing isn't mistaken for the agent
    /// working. This window also drives the Typing cue and attention
    /// engagement, so it is about somebody typing NOW; whether a run was used
    /// at all, macros included, is the separate [`Engine::note_pty_used`] mark,
    /// and the rapid-exit rule asks either.
    pub fn note_pty_input(&mut self, tab_id: &str) {
        self.pty_input.insert(tab_id.to_string(), Instant::now());
    }

    /// Mark that a write reached this PTY on somebody's behalf during the run
    /// now in flight, which exempts the run from the rapid-exit failure. Every
    /// write a surface forwards counts (keys, pastes, macros, pointer reports)
    /// except one nobody caused: an empty write, a focus report, or a mouse
    /// report too malformed to read, all of which [`classify_pty_write`]
    /// calls `Ignored`.
    ///
    /// [`classify_pty_write`]: crate::pty::classify_pty_write
    pub fn note_pty_used(&mut self, id: &str, bytes: &[u8]) {
        self.note_pty_used_kind(id, crate::pty::classify_pty_write(bytes));
    }

    fn note_pty_used_kind(&mut self, id: &str, kind: crate::pty::PtyWriteKind) {
        if !matches!(kind, crate::pty::PtyWriteKind::Ignored) {
            self.pty_used.insert(id.to_string());
        }
    }

    /// Whether this run of the PTY was typed into or written to by anybody,
    /// which is what separates a person quitting a CLI from a provider that
    /// never came up. See [`RAPID_EXIT_WINDOW`].
    pub fn pty_run_was_used(&self, id: &str) -> bool {
        self.pty_input.contains_key(id) || self.pty_used.contains(id)
    }

    /// Record that a forwarded POINTER report just reached this PTY. This is
    /// deliberately NOT `note_pty_input`: a pointer report must never light the
    /// Typing state, but it does make the child repaint, and that repaint must
    /// not be mistaken for the agent working. See [`Engine::is_agent_streaming`].
    ///
    /// How long it suppresses depends on the gesture, and motion suppresses
    /// nothing, so a `Motion` report stamps no entry at all (see
    /// [`pointer_suppression_window`]).
    pub fn note_pty_pointer(&mut self, id: &str, report: crate::pty::PointerReport) {
        if let Some(window) = pointer_suppression_window(report) {
            self.note_pty_pointer_window(id, window);
        }
    }

    /// Stamp the pointer window directly, for a caller that already resolved
    /// the window (the TUI folds several reports from one input drain into the
    /// longest of their windows before stamping once).
    pub fn note_pty_pointer_window(&mut self, id: &str, window: Duration) {
        self.pty_pointer.insert(
            id.to_string(),
            PointerStamp {
                at: Instant::now(),
                window,
            },
        );
    }

    /// Classify a batch of bytes a surface just wrote to a PTY and stamp the
    /// window it belongs to, if any. The single entry point both surfaces use,
    /// so the TUI and the web can never disagree about what a wheel report is.
    /// Returns the classification for callers that want to log or assert on it.
    pub fn note_pty_write(&mut self, id: &str, bytes: &[u8]) -> crate::pty::PtyWriteKind {
        let kind = crate::pty::classify_pty_write(bytes);
        match kind {
            crate::pty::PtyWriteKind::Typing => self.note_pty_input(id),
            crate::pty::PtyWriteKind::Pointer(report) => self.note_pty_pointer(id, report),
            crate::pty::PtyWriteKind::Ignored => {}
        }
        self.note_pty_used_kind(id, kind);
        kind
    }

    /// Whether a pointer report was forwarded to this PTY recently enough that
    /// any output it provoked is a REPAINT the user asked for, not the agent
    /// producing work. While this is true the working decision stops inferring
    /// anything from output text and defers to the agent's own progress report.
    ///
    /// "Recently enough" is per stamp, not one constant: a wheel notch holds
    /// this true for [`POINTER_REPAINT_WINDOW`] and a click for the much
    /// shorter [`POINTER_CLICK_REPAINT_WINDOW`].
    pub fn recent_pointer_input(&self, id: &str) -> bool {
        self.pty_pointer.get(id).is_some_and(PointerStamp::is_fresh)
    }

    /// Returns whether the tab's agent should read as "working". Priority: real
    /// PTY OUTPUT wins over everything, then the agent's own OSC 9;4 progress
    /// report, then idle.
    ///
    /// - Rendered output within [`AGENT_STREAMING_WINDOW`] means working.
    ///   `pty_activity` is stamped only on real content changes in the
    ///   terminal's active area, so this is genuine agent output rather than an
    ///   OSC status sequence, and it overrides the OSC report everywhere: an
    ///   agent that misreports idle while still printing reads as working. The
    ///   two exceptions are both output the user caused: keystroke echo within
    ///   [`AGENT_INPUT_SUPPRESSION_WINDOW`], and the repaint a child answers a
    ///   forwarded pointer report with, whose length depends on the gesture (see
    ///   [`pointer_suppression_window`]).
    /// - No fresh, non-echo output falls back to a fresh OSC 9;4 progress
    ///   report. A report older than [`PROGRESS_AUTHORITY_WINDOW`] grants no
    ///   authority, so a crashed agent that stopped reporting cannot stick it on.
    /// - Otherwise idle.
    ///
    /// Keyed by tab id, never session id.
    pub fn is_agent_streaming(&self, tab_id: &str) -> bool {
        // TEXT WINS: a visible content change is the ground truth that the agent is
        // producing work, and it overrides the agent's own OSC progress claims.
        // Discount only output that is the terminal echoing recent keystrokes.
        let streaming = self
            .pty_activity
            .get(tab_id)
            .is_some_and(|t| t.elapsed() < AGENT_STREAMING_WINDOW);
        let typing = self
            .pty_input
            .get(tab_id)
            .is_some_and(|t| t.elapsed() < AGENT_INPUT_SUPPRESSION_WINDOW);
        // A forwarded pointer report makes the child repaint on demand, so while
        // one is fresh the output text says nothing about whether the agent is
        // working and the decision defers to the agent's own report below.
        let pointer = self.recent_pointer_input(tab_id);
        if streaming && !typing && !pointer {
            return true;
        }
        // No fresh (non-echo, non-repaint) output: consult the agent's own
        // OSC 9;4 report.
        if let Some(report) = self.pty_progress.get(TabIdRef::new(tab_id))
            && report.at.elapsed() < PROGRESS_AUTHORITY_WINDOW
        {
            return report.working;
        }
        // No output and no fresh report: assume idle.
        false
    }

    /// Whether the user has forwarded keystrokes to this PTY within
    /// [`AGENT_INPUT_SUPPRESSION_WINDOW`], i.e. it is currently "typing". This is
    /// the sole source of the Typing state and works for both tab ids and
    /// terminal ids (both stamp `pty_input` via [`Engine::note_pty_input`]).
    /// A forwarded pointer report is NOT typing and never reaches this map; it
    /// stamps `pty_pointer` instead (see [`Engine::note_pty_write`]).
    /// It is exactly the suppression predicate `is_agent_streaming` uses to void
    /// streaming, surfaced so the `ViewModel` can render a distinct Typing cue.
    pub fn is_typing(&self, id: &str) -> bool {
        self.pty_input
            .get(id)
            .is_some_and(|t| t.elapsed() < AGENT_INPUT_SUPPRESSION_WINDOW)
    }

    /// Whether a companion terminal is busy, its Working cue. Unlike an agent it
    /// is busy in two cases: streaming output now (`is_agent_streaming`), or a
    /// foreground app running in it even while quiet, which a set
    /// `foreground_cmd` reports. Typing takes precedence, matching how
    /// `is_agent_streaming` voids streaming during input. False for an unknown
    /// id.
    ///
    /// Scrolling suppresses only the first case. The output half is an inference
    /// from repaint text, and a repaint the user's own wheel provoked is no
    /// evidence, so `is_agent_streaming` discounts it (see
    /// [`POINTER_REPAINT_WINDOW`]). The foreground-app half is a fact read off
    /// the kernel: a `vim` that repaints because somebody scrolled it is still
    /// `vim` running, so scrolling must not hide it.
    pub fn terminal_is_working(&self, terminal_id: &str) -> bool {
        if self.is_typing(terminal_id) {
            return false;
        }
        if self.is_agent_streaming(terminal_id) {
            return true;
        }
        self.companion_terminals
            .get(terminal_id)
            .and_then(|t| t.foreground_cmd.as_deref())
            .is_some_and(|cmd| !cmd.is_empty())
    }

    /// The terminal identity dux should apply when launching an agent, resolved
    /// from the configured mode, the owning surface, and the inherited-env probe.
    /// Companion terminals reuse it too so a plain shell sees the same identity.
    pub(crate) fn resolved_identity(&self) -> crate::term_identity::TerminalIdentity {
        let mode = crate::config_effective::effective_terminal_identity(
            &self.config.capabilities.terminal_identity,
        );
        crate::term_identity::resolve_identity(mode, self.surface_kind, &self.host_env)
    }

    /// Poll every provider for attention and progress signals once per tick,
    /// mirroring [`Engine::poll_pty_activity`]. This is the single drain site for
    /// the consuming per-tab attention flag (both the TUI run loop and the web
    /// engine actor call it exactly once per tick, and never at the same time).
    ///
    /// - Progress reports are captured unconditionally (they feed the working
    ///   indicator regardless of the attention preference).
    /// - Attention signals are drained every call so a suppressed one never
    ///   lingers, but only set the flag when `attention_indicator` is on AND the
    ///   user is not currently engaged with that tab (looking at it or typing
    ///   into it). Looking at or typing into a tab also clears an existing flag.
    pub fn poll_agent_signals(&mut self) {
        let now = Instant::now();
        let enabled = self.config.ui.attention_indicator;
        let count_bell = self.config.ui.attention_on_bell;

        // Collect first: iterating `providers` borrows it immutably, so the
        // per-tab map mutations below must happen after the loop.
        let mut progress_updates: Vec<(TabId, ProgressReport)> = Vec::new();
        let mut fired: Vec<TabId> = Vec::new();
        for (tab_id, provider) in &self.providers {
            if let Some(report) = provider.progress_report() {
                progress_updates.push((tab_id.clone(), report));
            }
            // Always drain (consume) the flag so a toggle can't replay a stale
            // signal; only record the hit while the feature is enabled.
            if provider.take_attention(if count_bell {
                crate::pty::BellPolicy::Counts
            } else {
                crate::pty::BellPolicy::Ignored
            }) && enabled
            {
                fired.push(tab_id.clone());
            }
        }

        for (tab_id, report) in progress_updates {
            self.pty_progress.insert(tab_id, report);
        }

        // Direct field borrows (not a `self` method) so the disjoint mutable
        // borrow of `needs_attention` below is allowed alongside these reads.
        let viewed = &self.agent_viewed;
        let typed = &self.pty_input;
        let engaged = |tab: &TabIdRef| attention_engaged(viewed, typed, tab, now);
        let indicator = if enabled {
            crate::engine::AttentionIndicator::On
        } else {
            crate::engine::AttentionIndicator::Off
        };
        apply_attention_decision(&mut self.needs_attention, &fired, indicator, engaged);
    }

    /// Drain every provider's captured passthrough ring and return the bytes to
    /// forward to the host terminal, honoring the capability gates. Called once per
    /// tick by the TUI (the web bridges these client-side instead).
    ///
    /// Every ring is drained on every call regardless of the gates ("always drain,
    /// discard when gated") so toggling a switch never replays a stale backlog and
    /// the rings stay bounded. Gating: the `passthrough` master switch drops
    /// everything when off; a `ClipboardSet` is additionally gated by
    /// `clipboard_passthrough` (`focused` forwards only the tab the user is viewing,
    /// `always` forwards any, `off` never); notifications and progress forward from
    /// every tab so a background agent can still raise a desktop notification. When
    /// `wrap_for_tmux` the canonical bytes are re-wrapped in a tmux passthrough
    /// envelope so they survive the tmux dux itself runs under.
    pub fn take_host_passthrough(
        &mut self,
        focused_tab: Option<&str>,
        wrap: PassthroughWrap,
    ) -> Vec<u8> {
        let master = self.config.capabilities.passthrough;
        // Pure on the per-tick path: an unrecognized value is said once, at
        // config load/reload.
        let clipboard_mode =
            crate::config_effective::effective_clipboard_passthrough(&self.config.capabilities);
        let mut out = Vec::new();
        for (tab_id, provider) in &self.providers {
            // Always drain (keeps the ring bounded even for a headless server).
            let seqs = provider.take_passthrough();
            if !master {
                continue;
            }
            for seq in seqs {
                let forward = match seq.kind {
                    crate::attention::CapturedKind::ClipboardSet => match clipboard_mode {
                        crate::config::ClipboardPassthroughMode::Always => true,
                        crate::config::ClipboardPassthroughMode::Off => false,
                        crate::config::ClipboardPassthroughMode::Focused => {
                            focused_tab == Some(tab_id.as_str())
                        }
                    },
                    // Notifications and progress forward from every tab.
                    _ => true,
                };
                if !forward {
                    continue;
                }
                if wrap == crate::engine::PassthroughWrap::Tmux {
                    out.extend_from_slice(&crate::attention::tmux_wrap(&seq.bytes));
                } else {
                    out.extend_from_slice(&seq.bytes);
                }
            }
        }
        out
    }

    /// Drain and discard every provider's captured passthrough ring without
    /// forwarding anything. Called on a surface flip (TUI to serve, or serve back
    /// to TUI) so the newly-active surface starts from a clean slate: capture stays
    /// always-on across the flip (so nothing is missed mid-flip), but the backlog
    /// that accumulated while the other surface owned the host is dropped rather
    /// than replayed to a terminal that never saw the original context.
    pub fn discard_passthrough_backlog(&mut self) {
        for provider in self.providers.values() {
            let _ = provider.take_passthrough();
        }
    }

    /// Whether the dux process is running under tmux, per the single host-env
    /// probe. This is the one tmux predicate: both the terminal-identity resolver
    /// (see through tmux to the outer terminal) and the TUI's passthrough wrap
    /// decision read it, so they can never disagree. `TMUX` set-but-empty does not
    /// count; an inherited `TERM_PROGRAM=tmux` does.
    pub fn host_under_tmux(&self) -> bool {
        self.host_env.under_tmux()
    }

    /// Record that the user is actively looking at the given tab's live view
    /// (TUI: the focused, interactive agent tab; web: a PTY subscribe). This both
    /// clears an existing attention flag immediately and suppresses a new one for
    /// [`ATTENTION_ENGAGED_WINDOW`] so an agent you are watching never nags you.
    ///
    /// Takes a plain `&str`: this is a transport-facing entry point and the id
    /// arrives unclassified from a client. It is named as a tab id here, at the
    /// door, which is where an unknown-kind id is supposed to be classified.
    pub fn note_agent_viewed(&mut self, tab_id: &str) {
        self.agent_viewed.insert(TabId::new(tab_id), Instant::now());
        self.needs_attention.remove(TabIdRef::new(tab_id));
    }

    /// Like [`Engine::note_agent_viewed`], but only when `tab_id` resolves to a
    /// real agent tab. This is the entry point for surface transports that take an
    /// unvalidated id from a client (the web PTY-subscribe and viewed-ping paths):
    /// gating here, in core, keeps `agent_viewed` from accumulating entries for
    /// stale deep links, retries, or bogus ids, and keeps the check in one place
    /// rather than reimplemented per surface.
    pub fn note_agent_viewed_if_known(&mut self, tab_id: &str) {
        if self.owning_session_for_tab(tab_id).is_some() {
            self.note_agent_viewed(tab_id);
        }
    }

    /// Whether the given tab currently has an unacknowledged attention signal.
    /// Keyed by TAB id; the sidebar rolls this up across an agent's tabs.
    pub fn tab_needs_attention(&self, tab_id: &str) -> bool {
        self.needs_attention.contains(TabIdRef::new(tab_id))
    }

    /// Whether this tab's LAST run ended badly (a failed launch, or a non-zero
    /// exit). See [`Engine::failed_tab_runs`] for what the answer is for.
    pub fn tab_last_run_failed(&self, tab_id: &str) -> bool {
        self.failed_tab_runs.contains_key(TabIdRef::new(tab_id))
    }

    /// This tab's recorded verdict, when its last run ended badly. The card is a
    /// diagnosis surface, so the surfaces read the whole record rather than the
    /// existence of one.
    pub fn tab_run_verdict(&self, tab_id: &str) -> Option<&crate::tab_verdict::TabRunVerdict> {
        self.failed_tab_runs.get(TabIdRef::new(tab_id))
    }

    /// Record that this tab's last run ended badly, and HOW. Called wherever a
    /// bad ending is observed: the launch-failed event and the non-zero-exit
    /// prune. The excerpt is captured by the caller at the one moment the dying
    /// client can still be read; nothing tops it up afterwards.
    pub fn mark_tab_run_failed(
        &mut self,
        tab_id: &TabIdRef,
        ending: crate::tab_verdict::TabRunEnding,
        excerpt: Vec<String>,
    ) {
        self.failed_tab_runs.insert(
            tab_id.to_owned(),
            crate::tab_verdict::TabRunVerdict::new(ending, excerpt),
        );
    }

    /// Forget a tab's recorded failure: a launch has been dispatched for it, so
    /// whatever happens next is the verdict that counts.
    pub fn clear_tab_run_failure(&mut self, tab_id: &TabIdRef) {
        self.failed_tab_runs.remove(tab_id);
    }

    /// Whether `pred` holds for ANY tab of the session, the session-slot tab
    /// included. The one any-tab rollup shape every per-agent liveness question
    /// is asked through: the slot tab is resolved through the session's pointer
    /// (never inferred from an id that looks like a session id) and the extras
    /// are the stored rows that name this session.
    fn any_tab(&self, session_id: &str, pred: impl Fn(&str) -> bool) -> bool {
        if pred(self.slot_tab_id_of(SessionIdRef::new(session_id)).as_str()) {
            return true;
        }
        self.agent_tabs
            .values()
            .any(|t| t.session_id == session_id && pred(&t.id))
    }

    /// Whether ANY tab of the session (session-slot or extra) currently needs
    /// attention. The any-tab rollup the sidebar row uses, mirroring how
    /// `working` rolls up. Cheap: `needs_attention` is usually empty, so this
    /// short-circuits without scanning tabs.
    pub fn session_needs_attention(&self, session_id: &str) -> bool {
        if self.needs_attention.is_empty() {
            return false;
        }
        self.any_tab(session_id, |tab_id| self.tab_needs_attention(tab_id))
    }

    /// Whether ANY tab of the session (session-slot or extra) is currently
    /// streaming output. The any-tab rollup the sidebar row's "working" spinner
    /// uses, mirroring `session_needs_attention` and the viewmodel's `working`
    /// field, so an agent whose non-slot tab is streaming still reads as working.
    pub fn session_is_streaming(&self, session_id: &str) -> bool {
        self.any_tab(session_id, |tab_id| self.is_agent_streaming(tab_id))
    }

    /// Whether ANY tab of the session (session-slot or extra) is currently being
    /// typed into. The any-tab rollup mirroring `session_is_streaming`, so the
    /// sidebar row can show a Typing cue whenever the user is typing into any of
    /// the agent's tabs.
    pub fn session_is_typing(&self, session_id: &str) -> bool {
        self.any_tab(session_id, |tab_id| self.is_typing(tab_id))
    }

    /// True if the given key is currently marked in-flight.
    pub fn is_in_flight(&self, key: &InFlightKey) -> bool {
        self.in_flight.contains(key)
    }

    pub(crate) fn spawn_project_persistence(
        &mut self,
        action: ProjectPersistenceAction,
        status_op_id: Option<String>,
    ) {
        self.project_writes_in_flight += 1;
        let db_path = self.paths.sessions_db_path.clone();
        // Taken here, on the engine thread, in the order the changes are
        // asked for; a worker that never runs gives its turn up.
        let ticket = crate::changes_lane::ticket(&project_persistence_lane(&db_path));
        let action_for_panic = action.clone();
        let status_op_id_for_panic = status_op_id.clone();
        let action_if_unspawned = action.clone();
        let status_op_id_if_unspawned = status_op_id.clone();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "project-persistence".into(),
                in_flight_key: None,
                panic_event: Some(Box::new(move |reason| {
                    WorkerEvent::ProjectPersistenceCompleted {
                        action: action_for_panic,
                        result: Err(format!("Project-persistence worker panicked: {reason}")),
                        status_op_id: status_op_id_for_panic,
                    }
                })),
            },
            move |tx| {
                let _turn = ticket.wait();
                let result = SessionStore::open_live(&db_path)
                    .and_then(|store| write_project_action(&store, &action))
                    .map_err(|err| format!("{err:#}"));
                // Sent while the turn is held, so the next change's completion
                // cannot be drained ahead of this one.
                let _ = tx.send(WorkerEvent::ProjectPersistenceCompleted {
                    action,
                    result,
                    status_op_id,
                });
            },
        );
        // A worker that never started never answers: answer for it, so the
        // save's busy gets its final.
        if matches!(spawned, BackgroundSpawn::SpawnFailed) {
            let _ = self
                .worker_tx
                .send(WorkerEvent::ProjectPersistenceCompleted {
                    action: action_if_unspawned,
                    result: Err(
                        "dux could not start a worker thread to save the project".to_string()
                    ),
                    status_op_id: status_op_id_if_unspawned,
                });
        }
    }

    /// Validate a raw path string before registering it as a project. Checks
    /// that the path exists, is a git repository root (not a folder inside
    /// one, and not git's internal directory), and is not already registered.
    /// Returns the canonicalized path on success or a user-facing error
    /// string on failure.
    ///
    /// This gate stops new interactive adds only. Already-registered projects
    /// and config/SQLite-sourced entries load through `load_projects`, whose
    /// looser `is_git_repo` probe is deliberately untouched so existing
    /// subfolder projects keep working.
    ///
    /// # Errors
    ///
    /// Returns the user-facing sentence when the path is not a git repository,
    /// sits inside one or inside its git directory, or is already a project.
    pub fn validate_project_add_path(
        &self,
        raw_path: &str,
    ) -> std::result::Result<PathBuf, String> {
        crate::project_browser::validate_add_path(raw_path, &self.project_paths())
    }

    /// Every registered project's path, as stored, for a check that runs off
    /// the engine thread against what is registered now.
    pub fn project_paths(&self) -> Vec<String> {
        self.projects
            .iter()
            .map(|project| project.path.clone())
            .collect()
    }

    /// Validate a raw path string before initializing it as a brand-new git
    /// repository and registering it as a project. The folder must exist, must
    /// not already be (or sit inside) a git repository, and must not already
    /// be registered. Unlike the add gate, `Indeterminate` fails closed here:
    /// this validation front-runs a mutation (`git init`).
    ///
    /// # Errors
    ///
    /// Returns the user-facing sentence when the path is not an existing folder,
    /// is or sits inside a git repository (or its git directory), cannot be
    /// classified, or is already a project.
    pub fn validate_project_init_path(
        &self,
        raw_path: &str,
    ) -> std::result::Result<PathBuf, String> {
        crate::project_browser::validate_init_path(raw_path, &self.project_paths())
    }

    /// Rebuild config.toml's `[[projects]]` from the current runtime projects and
    /// persist via the shared writer. Surfaces (web) call this after a project
    /// persistence so the portable config stays in sync with SQLite. (The TUI has
    /// its own config-sync path.) Eager synchronous write via the queue; blocks
    /// until the writer confirms or times out.
    ///
    /// # Errors
    ///
    /// Returns an error when the config writer does not confirm the save.
    pub fn persist_projects_to_config(&mut self) -> anyhow::Result<()> {
        self.config.projects = self
            .projects
            .iter()
            .map(project_to_project_config)
            .collect();
        self.config_writer
            .save_eager(self.config.clone())
            .map_err(|e| anyhow::anyhow!(e))
    }

    /// Apply a freshly-reloaded config to the running engine (headless subset of
    /// the TUI's apply): refresh GitHub-integration flag, re-merge projects from
    /// the store under the new config, swap the config, and refresh derived
    /// project/branch-sync state. View concerns (theme, keybindings, panes) are
    /// the surface's responsibility and are not touched here.
    ///
    /// # Errors
    ///
    /// Returns an error when the session database cannot load the projects to
    /// merge; the new config is still adopted.
    pub fn apply_reloaded_config(&mut self, config: Config) -> anyhow::Result<()> {
        self.apply_reloaded_config_probing(config, GhReprobe::Now)
    }

    /// The project list the reload that just finished built on its worker,
    /// for the apply of its config to adopt. `None` when it built none, or
    /// when the projects changed after the reload started (a base change
    /// landing, say): the worker's list could be older than that change, so
    /// the apply builds the list again rather than restore stale state.
    /// Only what a reload decides is compared (see
    /// [`same_reload_owned_projects`]): a branch-status poll landing meanwhile
    /// does not count, and its answer is kept over the worker's.
    pub fn take_reloaded_projects(&mut self) -> Option<Vec<Project>> {
        let reload = self.reloaded_projects.take()?;
        if !same_reload_owned_projects(&reload.at_start, &self.projects) {
            return None;
        }
        // The worker read each checkout during the reload, so its answer
        // stands unless the workspace learned something since the reload
        // started (a branch-status poll landed): that is newer.
        let mut built = reload.built?;
        for project in &mut built {
            let Some(live) = self.projects.iter().find(|live| live.id == project.id) else {
                continue;
            };
            let start = reload.at_start.iter().find(|start| start.id == project.id);
            if start.is_none_or(|start| start.current_branch != live.current_branch) {
                project.current_branch.clone_from(&live.current_branch);
            }
            if start.is_none_or(|start| start.branch_status != live.branch_status) {
                project.branch_status = live.branch_status;
            }
        }
        Some(built)
    }

    /// [`Self::apply_reloaded_config`] that leaves the `gh` probe a reload
    /// owes to whoever applies the config next: a coalesced reload applies it
    /// only to drain the deferred commands, then hands it back to the surface,
    /// whose own apply asks once.
    pub(crate) fn apply_reloaded_config_for_drain(&mut self, config: Config) -> anyhow::Result<()> {
        self.apply_reloaded_config_probing(config, GhReprobe::LeftToSurface)
    }

    fn apply_reloaded_config_probing(
        &mut self,
        config: Config,
        probe: GhReprobe,
    ) -> anyhow::Result<()> {
        let fallback = config.clone();
        let result = self.apply_reloaded_config_inner(config, probe);
        if result.is_err() {
            self.keep_reloaded_config(fallback);
        }
        result
    }

    /// Ask `gh` for a fresh answer when a reload owes one:
    /// `github_was_enabled` is whether the integration was on before it.
    ///
    /// Off-to-on through a config reload is the same transition as the
    /// toggle, and needs the same fresh answer from `gh`. A reload while the
    /// integration was already on re-probes too, but only when `gh` is not
    /// currently usable: reloading the config is a deliberate act and one of
    /// the reasons to perform it is having just fixed `gh`, so waiting out the
    /// timer would be needless. A reload with everything working stays a
    /// no-op, because there is nothing to recover and a probe costs a process.
    pub fn probe_gh_after_reload(&mut self, before: GithubIntegration) {
        if self.github_integration_enabled
            && (before == GithubIntegration::Disabled
                || !matches!(self.gh_status, crate::model::GhStatus::Available))
        {
            self.spawn_gh_status_check();
        }
    }

    /// Whether the GitHub integration is on now, for a reload to compare
    /// against what it turns it into.
    pub fn github_integration(&self) -> GithubIntegration {
        if self.github_integration_enabled {
            GithubIntegration::Enabled
        } else {
            GithubIntegration::Disabled
        }
    }

    /// A surface could not finish applying a reloaded config (the error is
    /// its own to report). The engine still adopts the new config, so memory,
    /// the writer's base and the file agree: nothing old can be saved over the
    /// new file, and a deferred change already saved to it stays in memory
    /// too. Every surface's failed apply calls this.
    ///
    /// What the engine derives from the config is re-derived from the kept
    /// one. When the session database cannot be read (often the very reason
    /// the apply failed), the engine's projects are derived from the kept
    /// config's own projects alone, so memory, the writer's base and the
    /// file still agree.
    pub fn keep_reloaded_config(&mut self, config: Config) {
        self.github_integration_enabled = config.ui.github_integration;
        let derived = self
            .session_store
            .load_projects()
            .and_then(|stored| Ok((stored, self.session_store.load_project_created_ats()?)));
        match derived {
            Ok((stored, created)) => {
                self.projects = crate::project_browser::load_projects(&stored, &created, &config);
                let before = std::mem::replace(&mut self.config, config);
                self.pin_removed_provider_configs(&before, None);
                self.retune_after_config_swap();
            }
            Err(error) => {
                // The kept config's own projects stay (a project deleted from
                // the reloaded file by hand stays deleted), and the engine's
                // projects are derived from them alone, so memory, base and
                // file agree and a later save of the projects writes what the
                // file already has. The session database is reconciled on the
                // next sync that can read it.
                crate::logger::warn(&format!(
                    "the reloaded config's projects could not be matched with the session \
                     database ({error:#}); using the config file's projects until it can be read"
                ));
                self.projects = crate::project_browser::load_projects(
                    &config.projects,
                    &std::collections::HashMap::new(),
                    &config,
                );
                let before = std::mem::replace(&mut self.config, config);
                self.pin_removed_provider_configs(&before, None);
                self.retune_after_config_swap();
            }
        }
        self.refresh_project_defaults();
        self.update_branch_sync_sessions();
    }

    /// Pull-request sync after a reload swapped in a config:
    /// `github_was_enabled` is whether the integration was on before it.
    /// Turned off, the sync stops and its statuses go. Already on with a
    /// settled answer from `gh`, the sync set is re-derived and refreshed,
    /// re-seeded first so a manually attached PR's badge survives the reload
    /// without waiting for a cycle. Turned on, the `gh` probe the reload asked
    /// for decides, so nothing is armed here. Every surface's reload runs it.
    pub fn retune_pr_sync_after_reload(&mut self, before: GithubIntegration) {
        if !self.github_integration_enabled {
            self.clear_agent_prs();
            self.disarm_pr_sync();
        } else if before == GithubIntegration::Enabled
            && matches!(self.gh_status, crate::model::GhStatus::Available)
        {
            self.seed_pull_requests_from_store();
            self.update_pr_sync_sessions();
            self.spawn_initial_pr_refresh();
            self.spawn_pr_sync_worker();
        }
    }

    fn apply_reloaded_config_inner(
        &mut self,
        config: Config,
        probe: GhReprobe,
    ) -> anyhow::Result<()> {
        let before = self.github_integration();
        self.github_integration_enabled = config.ui.github_integration;
        if probe == GhReprobe::Now {
            self.probe_gh_after_reload(before);
        }
        self.projects = match self.take_reloaded_projects() {
            Some(projects) => projects,
            None => crate::project_browser::load_projects(
                &self.session_store.load_projects()?,
                &self.session_store.load_project_created_ats()?,
                &config,
            ),
        };
        let before_config = std::mem::replace(&mut self.config, config);
        self.pin_removed_provider_configs(&before_config, None);
        self.retune_after_config_swap();
        self.refresh_project_defaults();
        self.update_branch_sync_sessions();
        Ok(())
    }

    /// Re-point the live machinery at `self.config` after a reload swapped it
    /// in: the log level, and both poll loops. The loops re-read their shared
    /// interval on every wait and the branch-sync spawn is idempotent, so this
    /// also covers a reload that turns branch sync on from `0`. Each surface
    /// applies a reload its own way, so both call this rather than relying on
    /// the other's path.
    pub fn retune_after_config_swap(&mut self) {
        self.reconcile_missing_providers();
        // The config just adopted is what the file holds now, so it is the
        // base the writer's three-way saves patch against: a key someone else
        // sets on disk afterwards is never undone by a save from memory.
        self.config_writer.set_base(self.config.clone());
        crate::logger::set_level(&self.config.logging.level);
        crate::logger::set_rotation(&self.config.logging);
        self.pr_poll_interval_secs.store(
            u64::from(crate::config::effective_pr_poll_interval_seconds(
                self.config.ui.pr_poll_interval_seconds,
            )),
            Ordering::Relaxed,
        );
        self.pr_poll_inactive_interval_secs.store(
            u64::from(crate::config::effective_pr_poll_inactive_interval_seconds(
                self.config.ui.pr_poll_inactive_interval_seconds,
            )),
            Ordering::Relaxed,
        );
        // The plan carries how many earlier branches a cycle asks about and the
        // settled recheck, so a reload that changed them takes effect at once.
        self.write_pr_sync_plan();
        self.spawn_branch_sync_worker();
    }

    /// Re-resolve each project's effective default provider against the active
    /// config, falling back to the global default when unset or unconfigured.
    pub fn refresh_project_defaults(&mut self) {
        let fallback = self.config.default_provider();
        for project in &mut self.projects {
            project.default_provider = project
                .explicit_default_provider
                .as_ref()
                .filter(|p| self.config.providers.commands.contains_key(p.as_str()))
                .cloned()
                .unwrap_or_else(|| fallback.clone());
        }
    }

    fn collect_missing_default_provider(&self) -> Option<MissingProviderFinding> {
        let (missing, already_logged) =
            if let Some(missing) = self.config.missing_default_provider.as_deref() {
                (missing, true)
            } else if !self
                .config
                .providers
                .commands
                .contains_key(&self.config.defaults.provider)
            {
                (self.config.defaults.provider.as_str(), false)
            } else {
                return None;
            };
        let fallback = crate::config::FALLBACK_PROVIDER;
        Some(MissingProviderFinding {
            target: MissingProviderTarget::Default,
            missing: missing.to_string(),
            fallback: fallback.to_string(),
            full_notice: crate::provider::missing_default_provider_notice(missing, fallback),
            short_clause: crate::provider::missing_default_provider_clause(missing, fallback),
            already_logged,
        })
    }

    fn collect_missing_providers(&self) -> Vec<MissingProviderFinding> {
        let mut findings: Vec<MissingProviderFinding> = self
            .collect_missing_default_provider()
            .into_iter()
            .collect();
        let fallback = self.config.default_provider();
        let fallback_str = fallback.as_str();
        let is_missing = |name: &str| !self.config.providers.commands.contains_key(name);

        for project in &self.projects {
            if let Some(explicit) = &project.explicit_default_provider
                && is_missing(explicit.as_str())
            {
                let missing = explicit.as_str();
                findings.push(MissingProviderFinding {
                    target: MissingProviderTarget::Project(project.id.clone()),
                    missing: missing.to_string(),
                    fallback: fallback_str.to_string(),
                    full_notice: crate::provider::missing_project_provider_notice(
                        &project.name,
                        missing,
                        fallback_str,
                    ),
                    short_clause: crate::provider::missing_project_provider_clause(
                        &project.name,
                        missing,
                        fallback_str,
                    ),
                    already_logged: false,
                });
            }
        }
        for session in &self.sessions {
            if is_missing(session.provider.as_str()) {
                let label = session.display_label();
                let missing = session.provider.as_str();
                findings.push(MissingProviderFinding {
                    target: MissingProviderTarget::Agent(session.id.clone()),
                    missing: missing.to_string(),
                    fallback: fallback_str.to_string(),
                    full_notice: crate::provider::missing_agent_provider_notice(
                        &label,
                        missing,
                        fallback_str,
                    ),
                    short_clause: crate::provider::missing_agent_provider_clause(
                        &label,
                        missing,
                        fallback_str,
                    ),
                    already_logged: false,
                });
            }
        }
        let mut tabs: Vec<&crate::model::AgentTab> = self.agent_tabs.values().collect();
        tabs.sort_by(|a, b| {
            a.session_id
                .cmp(&b.session_id)
                .then_with(|| a.sort_order.cmp(&b.sort_order))
                .then_with(|| a.id.cmp(&b.id))
        });
        for tab in tabs {
            if is_missing(tab.provider.as_str()) {
                let label = self
                    .session_by_id(&tab.session_id)
                    .map_or_else(|| tab.session_id.clone(), AgentSession::display_label);
                let missing = tab.provider.as_str();
                findings.push(MissingProviderFinding {
                    target: MissingProviderTarget::Tab(TabId::new(tab.id.clone())),
                    missing: missing.to_string(),
                    fallback: fallback_str.to_string(),
                    full_notice: crate::provider::missing_tab_provider_notice(
                        &label,
                        missing,
                        fallback_str,
                    ),
                    short_clause: crate::provider::missing_tab_provider_clause(
                        &label,
                        missing,
                        fallback_str,
                    ),
                    already_logged: false,
                });
            }
        }
        findings
    }

    /// Fall back to the default provider (or `claude`) for any unconfigured
    /// provider on defaults, projects, agents, or tabs, and bring the one
    /// missing-provider warning up to date.
    pub fn reconcile_missing_providers(&mut self) {
        if self.config.missing_default_provider.as_deref().is_none()
            && !self
                .config
                .providers
                .commands
                .contains_key(&self.config.defaults.provider)
        {
            let missing = self.config.defaults.provider.clone();
            self.config.missing_default_provider.set(Some(missing));
            self.config.defaults.provider = crate::config::FALLBACK_PROVIDER.to_string();
        }
        self.refresh_project_defaults();
        self.sync_missing_provider_warning();
    }

    /// Keep the one keyed missing-provider warning equal to what is missing a
    /// provider now: raised or replaced when that set changes, withdrawn when
    /// it empties, and left alone when it is unchanged.
    pub fn sync_missing_provider_warning(&mut self) {
        let findings = self.collect_missing_providers();
        let current: HashSet<(MissingProviderTarget, String, String)> = findings
            .iter()
            .map(|f| (f.target.clone(), f.missing.clone(), f.fallback.clone()))
            .collect();
        if current == self.missing_provider_warnings.shown {
            return;
        }
        for finding in &findings {
            let entry = (
                finding.target.clone(),
                finding.missing.clone(),
                finding.fallback.clone(),
            );
            if !finding.already_logged && !self.missing_provider_warnings.shown.contains(&entry) {
                crate::logger::warn(&finding.full_notice.to_string());
            }
        }
        self.missing_provider_warnings.shown = current;
        let event = match missing_provider_warning(findings) {
            Some(warning) => WorkerEvent::PollerStatus(warning),
            None => WorkerEvent::PollerStatusWithdrawn(MISSING_PROVIDERS_STATUS_KEY.to_string()),
        };
        let _ = self.worker_tx.send(event);
    }

    /// The one missing-provider warning as it stands now, for a web server
    /// that starts after it was raised: nobody connected to it then.
    pub fn standing_missing_provider_warning(&self) -> Option<StatusUpdate> {
        missing_provider_warning(self.collect_missing_providers())
    }

    /// Start the branch-sync poller, at most once, unless the config turns it
    /// off.
    pub fn spawn_branch_sync_worker(&self) {
        let configured = self.config.ui.branch_sync_interval;
        // Seeded even on the disabled path so a running loop from an earlier,
        // enabled config sees the `0` and naps instead of sweeping.
        self.branch_sync_interval_secs
            .store(u64::from(configured), Ordering::Relaxed);
        if configured == 0 {
            return; // disabled by config
        }
        // Idempotent: a long-lived poller must never be duplicated. The flip
        // hands a live engine to the other surface, which re-calls this; a
        // second call is a no-op. `swap` is the atomic test-and-set, placed
        // after the disabled check so the flag means "a poller thread is live".
        if self
            .branch_sync_worker_started
            .swap(true, Ordering::Relaxed)
        {
            return;
        }
        let interval_secs = Arc::clone(&self.branch_sync_interval_secs);
        let wait = Arc::clone(&self.branch_sync_wait);
        let sessions = Arc::clone(&self.branch_sync_sessions);
        // Per-worktree consecutive failures, owned by the loop because only the
        // loop knows what "consecutive" means here: one pass of the snapshot is
        // one cycle, and a worktree that answers again clears its own count.
        let mut streaks = crate::poller_status::FailureStreaks::default();
        // Where each worktree's HEAD reflog was last read up to.
        let mut cursors: HashMap<String, crate::branch_history::ReflogCursor> = HashMap::new();
        // Agents whose birth branch git cannot prove, not asked about again
        // until their branch changes or dux restarts.
        let mut unprovable: HashSet<String> = HashSet::new();
        // Agents this loop last found with no branch checked out, so the engine
        // hears about a change rather than every pass. Kept for an agent that
        // leaves the plan (a working copy that went missing), so when it comes
        // back on a branch the engine hears that the notice is over.
        let mut no_branch: HashSet<String> = HashSet::new();
        self.spawn_loop_worker(
            LoopWorkerSpec {
                label: "branch-sync".into(),
                feature: "branch status updates".into(),
                // Started once, at boot, and nothing asks for it again.
                remedy: crate::poller_status::REMEDY_RESTART_DUX.into(),
            },
            move |tx| {
                let secs = interval_secs.load(Ordering::Relaxed);
                let nap_ms = branch_sync_nap_secs(secs).saturating_mul(1_000);
                let mut slept_ms = 0u64;
                wait.waits_started.fetch_add(1, Ordering::Relaxed);
                while slept_ms < nap_ms {
                    let slice = wait
                        .slice_ms
                        .load(Ordering::Relaxed)
                        .max(1)
                        .min(nap_ms - slept_ms);
                    thread::sleep(Duration::from_millis(slice));
                    slept_ms += slice;
                    if interval_secs.load(Ordering::Relaxed) != secs {
                        // Retuned (including 0<->N): restart the wait on the new
                        // value rather than finishing one measured for the old.
                        return LoopControl::Continue;
                    }
                }
                if !branch_sync_should_poll(secs) {
                    return LoopControl::Continue;
                }
                // The plan is replaced whole, so a writer that panicked left
                // a whole one behind.
                let snapshot = sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let mut updates = Vec::new();
                for entry in &snapshot {
                    // With no branch checked out the agent keeps the branch it
                    // was last seen on: nothing has replaced it.
                    let Some(actual) = branch_sync_read(entry, tx, &mut streaks, &mut no_branch)
                    else {
                        continue;
                    };
                    if let Some(update) = branch_sync_update(
                        entry,
                        &actual,
                        &mut cursors,
                        &mut unprovable,
                        &wait.history_rescan,
                    ) {
                        updates.push(update);
                    }
                }
                if !updates.is_empty() && tx.send(WorkerEvent::BranchSyncReady(updates)).is_err() {
                    return LoopControl::Break; // receiver dropped, app is shutting down
                }
                LoopControl::Continue
            },
        );
    }
}

/// Read the branch one agent's worktree is on, for one branch-sync pass, and
/// say what that answer owes the surfaces. `None` when no branch is checked out
/// there or git could not answer, either way leaving nothing to sync.
///
/// A worktree with no branch checked out (a detached checkout, a rebase or a
/// bisect in progress) is an answer, not a failure: it counts toward no
/// streak, and the engine hears about it when it changes, not every pass. A
/// real failure is logged every time and warned about only after a streak, and
/// any answer from git takes down a warning that was standing, quietly.
fn branch_sync_read(
    entry: &BranchSyncEntry,
    tx: &std::sync::mpsc::Sender<WorkerEvent>,
    streaks: &mut crate::poller_status::FailureStreaks,
    no_branch: &mut HashSet<String>,
) -> Option<String> {
    let worktree = Path::new(&entry.worktree_path);
    let read = match crate::git::current_branch_opt(worktree) {
        Ok(read) => read,
        Err(err) => {
            crate::logger::error(&format!(
                "branch sync could not read the branch of {}: {err:#}",
                worktree.display()
            ));
            report_missing_directory(tx, &entry.session_id, worktree);
            // A blip is ordinary here (the agent's own commit holds the index
            // lock), so only a streak is worth a sentence.
            if streaks.record_failure(&entry.worktree_path) {
                let _ = tx.send(WorkerEvent::PollerStatus(
                    crate::poller_status::branch_sync_stuck(&entry.worktree_path),
                ));
            }
            return None;
        }
    };
    // The branch on screen being right again is the news, so nothing is said
    // in the warning's place.
    if streaks.record_success(&entry.worktree_path) {
        let _ = tx.send(
            crate::poller_status::PollerNotice::Withdraw(crate::poller_status::branch_sync_key(
                &entry.worktree_path,
            ))
            .into_worker_event(),
        );
    }
    let checkout = if read.is_some() {
        crate::worker::BranchCheckout::OnBranch
    } else {
        crate::worker::BranchCheckout::NoBranch
    };
    let known_without = no_branch.contains(&entry.session_id);
    if known_without != (checkout == crate::worker::BranchCheckout::NoBranch) {
        match checkout {
            crate::worker::BranchCheckout::OnBranch => no_branch.remove(&entry.session_id),
            crate::worker::BranchCheckout::NoBranch => no_branch.insert(entry.session_id.clone()),
        };
        let _ = tx.send(WorkerEvent::BranchCheckoutChanged {
            session_id: entry.session_id.clone(),
            checkout,
        });
    }
    read
}

/// One branch-sync pass over one agent whose branch was read as `actual`: the
/// switch, when there was one, and every branch its HEAD reflog shows it on
/// since the pass before (read from the cursor on, or again from the agent's
/// creation when the engine asked for a rescan), each with its identity.
///
/// It also captures the identity of a birth branch dux has none for, when git
/// can prove which ref it is: the worktree is on it, or its own creation entry
/// is from the moment the agent was created. A birth branch git cannot prove
/// is remembered in `unprovable` and not asked about again until the agent's
/// branch changes or dux restarts. `None` when the pass learned nothing. A
/// reflog git cannot read leaves the cursor where it was, so the next pass
/// tries again.
fn branch_sync_update(
    entry: &BranchSyncEntry,
    actual: &str,
    cursors: &mut HashMap<String, crate::branch_history::ReflogCursor>,
    unprovable: &mut HashSet<String>,
    rescan: &Mutex<HashSet<String>>,
) -> Option<crate::worker::BranchSyncUpdate> {
    let worktree = Path::new(&entry.worktree_path);
    if rescan
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&entry.session_id)
    {
        cursors.remove(&entry.worktree_path);
    }
    let moved_to = (actual != entry.branch_name).then(|| actual.to_string());
    if moved_to.is_some() {
        unprovable.remove(&entry.session_id);
    }
    let mut names = match crate::branch_history::scan_head_reflog(
        worktree,
        entry.created_at,
        cursors.get(&entry.worktree_path),
    ) {
        Ok((seen, cursor)) => {
            if let Some(cursor) = cursor {
                cursors.insert(entry.worktree_path.clone(), cursor);
            }
            seen
        }
        Err(err) => {
            crate::logger::warn(&format!(
                "branch sync could not read the HEAD reflog of {}: {err:#}",
                worktree.display()
            ));
            Vec::new()
        }
    };
    if let Some(moved_to) = &moved_to
        && !names.contains(moved_to)
    {
        names.push(moved_to.clone());
    }
    let mut seen = crate::branch_history::identities_of(worktree, names);
    // A row with no identity moves its tip only to a descendant of it.
    for sighting in &mut seen {
        if let Some((_, recorded)) = entry
            .recorded_tips
            .iter()
            .find(|(n, _)| *n == sighting.name)
            && !crate::branch_history::descends_from(worktree, &sighting.name, recorded)
        {
            sighting.tip = None;
        }
    }
    let birth_identity = entry
        .unidentified_birth
        .as_deref()
        .filter(|_| !unprovable.contains(&entry.session_id))
        .and_then(|birth| {
            let proven = crate::branch_history::branch_creation_entry(worktree, birth)
                .ok()
                .flatten()
                .filter(|identity| {
                    birth == actual
                        || crate::branch_history::within_legacy_window(
                            identity.unix,
                            entry.created_at,
                        )
                });
            if proven.is_none() {
                unprovable.insert(entry.session_id.clone());
            }
            proven.map(|identity| (birth.to_string(), identity))
        });
    (moved_to.is_some() || !seen.is_empty() || birth_identity.is_some()).then(|| {
        crate::worker::BranchSyncUpdate {
            session_id: entry.session_id.clone(),
            moved_to,
            seen,
            birth_identity,
        }
    })
}

/// Tell the engine a poller found an agent's directory gone.
///
/// A background poller's own git failure is the earliest anyone learns a
/// working copy has been deleted for an agent nobody is watching: the verdict
/// that would take it out of every enumerator is otherwise only refreshed at
/// startup, at creation and when the agent is on screen. Sent only for the one
/// error that means the directory is not there, so a mount that is down neither
/// wipes the agent's git surface nor offers to recreate a working copy that is
/// sitting safely where it always was.
fn report_missing_directory(
    tx: &std::sync::mpsc::Sender<WorkerEvent>,
    session_id: &str,
    directory: &Path,
) {
    if crate::git::directory_presence(directory) != crate::git::DirectoryPresence::Missing {
        return;
    }
    let _ = tx.send(WorkerEvent::FolderRepoStatusReady {
        session_id: session_id.to_string(),
        status: crate::git::FolderRepoStatus::Missing,
    });
}

/// Why a reconnect cannot start: the agent's directory is gone. A managed
/// working copy can be recreated; a standalone agent's folder is the user's,
/// so dux cannot.
fn reconnect_directory_missing_message(session: &AgentSession) -> StatusText {
    match &session.workspace {
        crate::model::AgentWorkspace::Managed(managed) => crate::status_text![
            "The working copy for agent ",
            q(session.display_label()),
            " at ",
            n(crate::home_path::shorten_home(Path::new(
                &managed.worktree_path
            ))),
            " no longer exists. Recreate the \
             working copy to check its branch out there again, or delete this agent."
        ],
        crate::model::AgentWorkspace::Folder(folder) => crate::status_text![
            "The folder agent ",
            q(session.display_label()),
            " runs in (",
            n(crate::home_path::shorten_home(Path::new(
                &folder.folder_path
            ))),
            ") no longer exists. Restore the folder, or delete this agent and create a new one pointing at the folder you want."
        ],
    }
}

/// Report, once each, the pull-request sync entries whose working copy has
/// gone, so their agents drop out of the plan on its next rebuild. The lock is
/// let go before anything is sent.
fn report_missing_pr_sync_worktrees(
    sessions: &Mutex<Vec<PrSyncEntry>>,
    tx: &std::sync::mpsc::Sender<WorkerEvent>,
) {
    let guard = sessions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let gone: Vec<(String, std::path::PathBuf)> = guard
        .iter()
        .map(|entry| {
            (
                entry.session_id.clone(),
                std::path::PathBuf::from(&entry.worktree_path),
            )
        })
        .filter(|(_, path)| {
            crate::git::directory_presence(path) == crate::git::DirectoryPresence::Missing
        })
        .collect();
    drop(guard);
    for (session_id, path) in gone {
        report_missing_directory(tx, &session_id, &path);
    }
}

/// Which agents this pull-request sync cycle covers: everything once the
/// inactive tail's slower clock is due, the active half otherwise. An unset
/// clock starts now rather than sweeping at once.
fn pr_sync_scope(
    last_inactive_sweep: &Mutex<Option<Instant>>,
    inactive_interval_secs: u64,
) -> crate::gh::SyncScope {
    let mut swept_at = last_inactive_sweep
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let since = if let Some(at) = *swept_at {
        at.elapsed()
    } else {
        *swept_at = Some(Instant::now());
        Duration::ZERO
    };
    if crate::gh::inactive_sweep_due(since, inactive_interval_secs) {
        *swept_at = Some(Instant::now());
        crate::gh::SyncScope::Everything
    } else {
        crate::gh::SyncScope::ActiveOnly
    }
}

impl Engine {
    /// Whether the new-agent-from-PR flow is available: GitHub integration is
    /// enabled in config AND the `gh` CLI is installed and authenticated. Mirrors
    /// the TUI's `github_pr_agent_command_available`. Surfaced on the `ViewModel`
    /// (`gh_available`) so the web dialog can hide/disable the PR mode rather
    /// than letting the user submit a command that the server will reject.
    pub fn pr_agent_command_available(&self) -> bool {
        self.github_integration_enabled
            && matches!(self.gh_status, crate::model::GhStatus::Available)
    }

    /// The configured `gh` re-check interval, clamped.
    ///
    /// The tick calls this, so the clamp is deliberately silent: an out-of-range
    /// value is warned about and corrected once, where the config was taken in
    /// (see [`crate::config::correct_github_probe_interval`]), which leaves
    /// nothing for this to say however often it is asked.
    pub(crate) fn github_probe_interval(&self) -> Duration {
        Duration::from_secs(
            crate::config::normalized_github_probe_interval(
                self.config.ui.github_probe_interval_secs,
            )
            .into(),
        )
    }

    /// Re-ask `gh` when the periodic re-check is due. Called once per tick by
    /// whichever surface is driving the engine (the terminal UI's run loop, or
    /// the web's maintenance sweep), the same way the PTY activity poll is.
    ///
    /// The decision is [`crate::gh::gh_reprobe_is_due`]; this only supplies the
    /// clock and spawns the worker, so nothing about `gh` is ever run on a UI
    /// thread and a wedged `gh` is bounded by the probe's own timeout.
    pub fn poll_gh_probe_schedule(&mut self) {
        self.retry_unread_pr_prefs();
        if !crate::gh::gh_reprobe_is_due(
            self.gh_status,
            if self.github_integration_enabled {
                crate::gh::GithubIntegration::Enabled
            } else {
                crate::gh::GithubIntegration::Disabled
            },
            self.gh_probe.last_probe_at.map(|at| at.elapsed()),
            self.github_probe_interval(),
        ) {
            return;
        }
        crate::logger::info(&format!(
            "[gh-integration] re-checking gh (status is {:?}); dux retries every {}s while \
             GitHub features are unavailable",
            self.gh_status,
            self.github_probe_interval().as_secs(),
        ));
        self.spawn_gh_status_check();
    }

    /// Re-ask `gh` right now because the user said so, from the TUI palette or
    /// the web app menu.
    ///
    /// Returns the sentence to show. Restarting dux is often not an option (it
    /// would take every running agent with it), so this is the way out of a
    /// paused integration that does not involve waiting for the timer. It is
    /// gated on the integration being enabled and NOT on the current status: a
    /// gesture that vanishes exactly when it would help is not a way back.
    pub fn request_gh_recheck(&mut self) -> StatusUpdate {
        if !self.github_integration_enabled {
            return StatusUpdate::warning(
                "The GitHub integration is turned off, so there is nothing to re-check. \
                 Turn it on first (ui.github_integration), and dux asks gh straight away.",
            )
            .with_key(crate::engine::events::GH_AVAILABILITY_STATUS_KEY);
        }
        self.gh_probe.announce_outcome = true;
        self.spawn_gh_status_check();
        StatusUpdate::info(
            "Re-checking the GitHub CLI: running gh auth status now, and the result \
             replaces this message when it lands.",
        )
        .with_key(crate::engine::events::GH_AVAILABILITY_STATUS_KEY)
    }

    /// Ask `gh` which hosts it can serve, on a worker.
    ///
    /// This is the same call the surfaces already make at startup to decide
    /// whether the GitHub features are available at all, so the startup case
    /// costs no extra process; it now keeps the parsed hosts instead of reducing
    /// the answer to a yes or a no. It is RE-RUN on every off-to-on transition of
    /// the GitHub integration (both toggles, both config reload paths), because
    /// an enterprise user who enables the integration after starting dux would
    /// otherwise be stuck with whatever the value was at boot.
    pub fn spawn_gh_status_check(&mut self) {
        // Not guarded against re-spawn: this is a one-shot job, and a fresh check
        // picks up any `gh login` the user did in the meantime. Overlapping runs
        // are made safe by the generation stamp rather than by a guard.
        if !self.github_integration_enabled {
            return;
        }
        // Stamped BEFORE the spawn, and carried on every way this probe can
        // finish, including the synthesised result of a panicking worker.
        self.gh_probe.generation = self.gh_probe.generation.wrapping_add(1);
        self.gh_probe.last_probe_at = Some(Instant::now());
        let generation = self.gh_probe.generation;
        let program = self.gh_probe.program.clone();
        let spawn = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "gh-status-check".into(),
                in_flight_key: None,
                // The primitive logs a panic at error level before this event is
                // built, so an obsolete probe that panics still writes an error
                // line even though the generation guard discards its result.
                // That is deliberate: a panic is a defect in dux's own code and
                // it really happened, and the generation stamp governs which
                // answer wins, not which events were true. The handler logs the
                // discard at debug level so the pair reads correctly.
                panic_event: Some(Box::new(move |reason| WorkerEvent::GhStatusChecked {
                    generation,
                    // A panic decided nothing, so it is reported as transient:
                    // the last known good host set stands, and a first probe
                    // that panics still moves the status off Unknown.
                    outcome: crate::gh::GhProbe::Transient(format!(
                        "gh host probe panicked: {reason}"
                    )),
                })),
            },
            move |tx| {
                let _ = tx.send(WorkerEvent::GhStatusChecked {
                    generation,
                    outcome: crate::gh::probe_github_hosts(&program),
                });
            },
        );
        if spawn != BackgroundSpawn::Spawned {
            // The primitive documents that a spawn it did not make produces NO
            // completion event and needs the caller to recover. Without this the
            // generation above is burned (so any older queued answer is
            // discarded) with nothing arriving to replace it, and a FIRST probe
            // would leave the status stuck on Unknown, which the interface
            // renders as neither available nor unavailable. Reported as
            // transient, through the normal channel, so it passes the same
            // generation guard as any other way this probe can finish.
            let _ = self.worker_tx.send(WorkerEvent::GhStatusChecked {
                generation,
                outcome: crate::gh::GhProbe::Transient(
                    "could not start the gh host probe worker".to_string(),
                ),
            });
        }
    }

    /// The worktree the changed-files watch is on, if any, read through a
    /// poisoned lock too, since the path behind it cannot be half-written.
    #[must_use]
    pub fn watched_worktree_path(&self) -> Option<PathBuf> {
        watched_worktree_of(&self.watched_worktree)
    }

    /// Point the changed-files watch at a session's worktree, or clear it. The
    /// cheap half, running no git: it resolves the session, sets
    /// `watched_worktree` and `watched_session_id`, and always empties the
    /// staged and unstaged lists so the pane never shows the previous watch's
    /// files between this call and the compute landing.
    ///
    /// The changed-files compute itself must not run on the calling thread: it
    /// shells out to several git subprocesses and would freeze every client on a
    /// slow repository or a git-lock stall. Every caller must follow this with
    /// `spawn_changed_files_refresh`; there is no inline exception.
    ///
    /// - `None`, or an unknown id, clears the watch and the lists and returns
    ///   `None`.
    /// - `Some(id)` for a known session watches its worktree, records the id,
    ///   empties the lists and returns `Some(worktree)`.
    ///
    /// For a standalone agent the watch is folder-driven: enrolled only while
    /// the folder is itself a repository, so nothing ever polls a plain folder,
    /// which would answer with an error every cycle. Opening the panel also
    /// refreshes the folder verdict, so a folder that has become a repository
    /// since the last look starts working here.
    #[must_use]
    pub fn set_watched_session(&mut self, session_id: Option<&str>) -> Option<PathBuf> {
        // Refresh first: the probe is off-thread, so this call still uses the
        // previous verdict and `FolderRepoStatusReady` re-enrols the watch when
        // the answer changes. That is the whole "noticed when the panel opens"
        // behavior, without a git subprocess on the engine thread.
        if let Some(id) = session_id {
            self.spawn_folder_repo_probe(id);
        }
        let resolved = session_id.and_then(|id| {
            let session = self.sessions.iter().find(|s| s.id == id)?;
            match &session.workspace {
                // Both kinds ask the same verdict: a managed working copy that
                // is gone is no more pollable than a folder with no repository,
                // and polling it would report "git is busy" every cycle about a
                // directory that is not there.
                crate::model::AgentWorkspace::Managed(managed) => self
                    .folder_repo_status(id)
                    .changes_panel_works()
                    .then(|| (id.to_string(), PathBuf::from(&managed.worktree_path))),
                crate::model::AgentWorkspace::Folder(folder) => self
                    .folder_repo_status(id)
                    .changes_panel_works()
                    .then(|| (id.to_string(), PathBuf::from(&folder.folder_path))),
            }
        });
        let worktree = resolved.as_ref().map(|(_, path)| path.clone());
        // Keep the background poller in sync with the watched worktree.
        self.watched_worktree
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone_from(&worktree);
        // The WATCHED SESSION is whichever session the panel is showing, even
        // when there is no repository to poll in it. Dropping the id here
        // instead would leave the previous session's id in place and let its
        // files render under a standalone agent's panel, which is the exact
        // cross-tab confusion this field exists to prevent.
        self.watched_session_id = session_id
            .filter(|id| self.sessions.iter().any(|s| &s.id == id))
            .map(str::to_string);
        // Always clear so the pane shows "no changes yet" (never the previous
        // watch's stale files) until the off-thread/inline compute lands.
        self.set_changed_files(Vec::new(), Vec::new());
        worktree
    }

    /// Replace both changed-file lists, moving
    /// [`Engine::changed_files_revision`] with them.
    pub fn set_changed_files(&mut self, staged: Vec<ChangedFile>, unstaged: Vec<ChangedFile>) {
        self.staged_files = staged;
        self.unstaged_files = unstaged;
        self.changed_files_revision = self.changed_files_revision.wrapping_add(1);
    }

    /// Whether the agent's worktree has no branch checked out right now (a
    /// detached checkout, a rebase or a bisect in progress), as branch sync
    /// last found it. False for a working copy that is gone, whose changes
    /// region says that instead.
    pub fn no_branch_checked_out(&self, session_id: &str) -> bool {
        self.no_branch_checked_out.contains(session_id)
            && self.folder_repo_status(session_id) != crate::git::FolderRepoStatus::Missing
    }

    /// The live repository verdict for the directory an agent lives in.
    ///
    /// A MANAGED agent answers [`crate::git::FolderRepoStatus::WorkingRepo`]
    /// until a probe says its working copy is gone: the worktree is a repository
    /// by construction, but the directory can still be deleted out from under
    /// dux (a CLI that merges its own branch takes the worktree with it). An
    /// unprobed managed agent therefore answers `WorkingRepo` rather than
    /// `Unprobed`: the ordinary case is that the directory is there, and
    /// starting every managed agent at a verdict that fails closed would refuse
    /// mutations for a moment on every restart.
    ///
    /// An unprobed standalone folder answers
    /// [`crate::git::FolderRepoStatus::Unprobed`] rather than "no repository":
    /// dux has not looked yet, and anything more definite would let a mutation
    /// through on a guess. It gates exactly as `Indeterminate` does but reads as
    /// a wait rather than a fault, which matters because a freshly created agent
    /// in a healthy repository spends a moment there. An unknown id keeps
    /// `Indeterminate`, having no folder to still be looking at.
    pub fn folder_repo_status(&self, session_id: &str) -> crate::git::FolderRepoStatus {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return crate::git::FolderRepoStatus::Indeterminate;
        };
        let default = match &session.workspace {
            crate::model::AgentWorkspace::Managed(_) => crate::git::FolderRepoStatus::WorkingRepo,
            crate::model::AgentWorkspace::Folder(_) => crate::git::FolderRepoStatus::Unprobed,
        };
        self.folder_repo_statuses
            .get(session_id)
            .copied()
            .unwrap_or(default)
    }

    /// Record what a changed-files read answered for one agent, and hand back
    /// the warning it owes, or the withdrawal of one, if any.
    ///
    /// The ONE place either poller escalates. It returns rather than emits
    /// because its two callers reach their surfaces differently: the terminal
    /// UI's poller turns this into an [`EventReaction`], while the web's changes
    /// service posts it onto the engine's worker lane so whichever surface is
    /// draining shows it. Both end up saying the same sentence on the same key.
    pub fn note_changed_files_outcome(
        &mut self,
        session_id: &str,
        outcome: crate::changes_status::ReadOutcome,
    ) -> Option<crate::poller_status::PollerNotice> {
        match outcome {
            crate::changes_status::ReadOutcome::Failed => {
                self.changed_files_failures.record_failure(session_id)
            }
            crate::changes_status::ReadOutcome::Succeeded => {
                self.changed_files_failures.record_success(session_id)
            }
        }
    }

    /// Record a changed-files outcome for a poller that is not the one draining
    /// worker events, and queue the warning it owes, or its withdrawal, on the
    /// engine's own worker lane.
    ///
    /// The web's changes service runs on the tokio side and cannot produce an
    /// [`EventReaction`]; going out through its own emitter instead would reach
    /// browsers only, and the terminal UI would never learn that the same
    /// repository is failing. The worker lane is the one road both surfaces
    /// already drain.
    pub fn post_changed_files_outcome(
        &mut self,
        session_id: &str,
        outcome: crate::changes_status::ReadOutcome,
    ) {
        if let Some(notice) = self.note_changed_files_outcome(session_id, outcome) {
            let _ = self.worker_tx.send(notice.into_worker_event());
        }
    }

    /// Queue a status on the engine's own worker lane, so whichever surface is
    /// draining shows it.
    ///
    /// The one road to both surfaces. A status raised inside a view handler
    /// reaches only the surface that ran the handler, and one emitted through the
    /// web's own emitter reaches only browsers; a worker or a poller answers to
    /// the user rather than to a surface, so its outcome goes here and is drained
    /// as an [`EventReaction::Status`] exactly once.
    pub fn post_status(&self, status: StatusUpdate) {
        let _ = self.worker_tx.send(WorkerEvent::PollerStatus(status));
    }

    /// Ask, through `ask`, for the reload dux owes after writing
    /// `config.toml` itself, so that reload is told apart from one somebody
    /// asked for and is not announced.
    pub fn reload_after_own_config_write<R>(&mut self, ask: impl FnOnce(&mut Self) -> R) -> R {
        self.reload_origin.begin_asking_after_own_write();
        let answer = ask(self);
        self.reload_origin.end_asking_after_own_write();
        answer
    }

    /// The sentence a surface owes before it touches an agent's directory, or
    /// `None` when the directory is there.
    ///
    /// One question for every door onto that directory: the editor's file tree,
    /// a file drop, a companion terminal's spawn, the changes panel. Each of
    /// them would otherwise open its own hole and answer with whatever the
    /// filesystem said, which is an ENOENT with no path in it and no way back.
    /// Both kinds of agent answer, because the remedy differs and neither is
    /// "try again".
    pub fn missing_directory_reason(&self, session_id: &str) -> Option<String> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let status = self.folder_repo_status(session_id);
        if status != crate::git::FolderRepoStatus::Missing {
            return None;
        }
        crate::working_copy::quiet_reason(
            status,
            Path::new(session.directory()),
            session.workspace.kind(),
        )
    }

    /// Whether a MANAGED agent's working copy is gone from disk.
    ///
    /// Its own question because it has its own answer: a directory that is not
    /// there is never "git is busy", and the agent cannot restart or resume
    /// until it is back. Always false for a standalone agent, whose folder is
    /// the user's and whose missing-folder sentence names a different remedy.
    pub fn working_copy_missing(&self, session_id: &str) -> bool {
        self.sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|s| s.workspace.as_managed().is_some())
            && self.folder_repo_status(session_id) == crate::git::FolderRepoStatus::Missing
    }

    /// Managed working-copy paths and current repository verdicts for `session_ids`.
    /// Standalone folders and unknown ids are skipped.
    pub fn managed_working_copies(
        &self,
        session_ids: &[String],
    ) -> Vec<(String, PathBuf, crate::git::FolderRepoStatus)> {
        session_ids
            .iter()
            .filter_map(|id| {
                let session = self.sessions.iter().find(|s| s.id == *id)?;
                let worktree = session.workspace.managed_worktree()?;
                Some((
                    id.clone(),
                    PathBuf::from(worktree),
                    self.folder_repo_status(id),
                ))
            })
            .collect()
    }

    /// Apply a disk-existence verdict for a managed agent, returning whether its
    /// effective status changed.
    pub fn record_managed_worktree_status(
        &mut self,
        session_id: &str,
        status: crate::git::FolderRepoStatus,
    ) -> bool {
        let Some(worktree) = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .and_then(|session| session.workspace.managed_worktree())
            .map(PathBuf::from)
        else {
            return false;
        };
        let changed = self.folder_repo_status(session_id) != status;
        self.folder_repo_statuses
            .insert(session_id.to_string(), status);
        if !changed {
            return false;
        }
        self.update_branch_sync_sessions();
        self.update_pr_sync_sessions();
        if self.watched_session_id.as_deref() == Some(session_id) {
            let watched = status.changes_panel_works().then_some(worktree);
            self.watched_worktree
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone_from(&watched);
            self.set_changed_files(Vec::new(), Vec::new());
            if let Some(worktree) = watched {
                self.spawn_changed_files_refresh(worktree);
            }
        }
        true
    }

    /// Ask, OFF the engine thread, what is at the directory an agent lives in,
    /// and post the answer back as [`WorkerEvent::FolderRepoStatusReady`].
    ///
    /// Two questions behind one door, because both surfaces read one verdict: a
    /// standalone folder is classified with `git::folder_repo_status` (several
    /// git subprocesses, which is why this must never run inline; a folder on a
    /// stalled network mount would otherwise freeze every client), while a
    /// managed working copy is a repository by construction and only has to be
    /// checked for existence. A no-op for an unknown id.
    ///
    /// Also a no-op while a probe for the same agent is already running. Every
    /// question about the folder asks for a refresh, the changed-files poll
    /// included, so without the guard an open changes panel is an unbounded
    /// loop of threads and git subprocesses. One probe in flight is enough: its
    /// answer is what the next question reads.
    pub fn spawn_folder_repo_probe(&mut self, session_id: &str) {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return;
        };
        let managed = session.workspace.as_managed().is_some();
        let folder = PathBuf::from(session.directory());
        let session_id = session_id.to_string();
        let key = InFlightKey::FolderRepoProbe(session_id.clone());
        if self.is_in_flight(&key) {
            return;
        }
        self.mark_in_flight(key);
        let label = format!("folder-repo-probe:{session_id}");
        let probed_session = session_id.clone();
        let started = self.spawn_loop_worker(
            LoopWorkerSpec {
                label,
                feature: "this agent's git status".into(),
                // One-shot: the in-flight key is released below, so the next
                // question about the folder starts a fresh probe.
                remedy: crate::poller_status::REMEDY_NEXT_LOOK_AT_AGENT.into(),
            },
            move |tx| {
                // Every question about the agent's directory starts here, on a
                // worker, so this is where its spelling joins the lane of the
                // directory it resolves to.
                crate::changes_lane::record_worktree(&folder);
                let status = if managed {
                    crate::git::managed_worktree_status(&folder)
                } else {
                    crate::git::folder_repo_status(&folder)
                };
                let _ = tx.send(WorkerEvent::FolderRepoStatusReady {
                    session_id: session_id.clone(),
                    status,
                });
                // One-shot: the next question about the folder asks again, and
                // the in-flight key above is what stops that becoming a loop.
                LoopControl::Break
            },
        );
        if !started {
            self.release_folder_repo_probe(&probed_session);
        }
    }

    /// Give the probe's single-instance slot back after a spawn that never
    /// started.
    ///
    /// [`Self::spawn_loop_worker`] does not clear in-flight keys itself, and
    /// this key is otherwise cleared only by the `FolderRepoStatusReady`
    /// handler, which a thread that never ran can never post. One failed spawn
    /// would pin the key for the rest of the run, leaving the folder answering
    /// `Unprobed`, every mutation refused and only a restart to heal it.
    /// Releasing the key re-arms the probe, so the next ask tries again.
    fn release_folder_repo_probe(&mut self, session_id: &str) {
        self.clear_in_flight(&InFlightKey::FolderRepoProbe(session_id.to_string()));
        crate::logger::warn(&format!(
            "could not start the folder classification for agent {session_id}, so dux does not \
             know yet whether its folder is a git repository; the next look will try again"
        ));
    }

    /// How many runtime PTYs are alive: one per launched provider tab plus one
    /// per companion terminal. This is the definition of "something is running"
    /// for the whole app, and it lives here so both surfaces answer it the same
    /// way instead of each re-deriving the expression.
    pub(crate) fn running_process_count(&self) -> usize {
        self.providers.len() + self.companion_terminals.len()
    }

    /// Keep [`Self::has_active_processes`] in step with the live PTY count.
    ///
    /// That flag is what [`Self::spawn_changed_files_poller`] reads to pick its
    /// cadence (2s while something runs, 10s while nothing does), so whichever
    /// surface owns the loop has to call this once per iteration, AFTER the work
    /// that starts and ends processes. Without it `dux server` would poll on
    /// the idle cadence with every agent in the workspace running.
    pub fn sync_has_active_processes(&self) {
        self.has_active_processes
            .store(self.running_process_count() > 0, Ordering::Relaxed);
    }

    /// Compute the changed files for `worktree` off the engine actor thread and
    /// post them back as a `ChangedFilesReady` event. The event carries the
    /// `worktree` it was computed for, so the drain in `process_worker_event`
    /// drops a result whose watch has since moved.
    ///
    /// A `git::changed_files` error rides along as `Err` and the drain leaves
    /// the lists untouched rather than emptying them, so a locked or unreadable
    /// repository never renders as a clean worktree and a surface waiting on
    /// this refresh can report the failure as a failure. Every caller runs this
    /// right after `set_watched_session`.
    ///
    /// Requests coalesce through [`ChangedFilesRefreshQueue`]: one worker at a
    /// time, one queued request, newest wins. A surface that asks on every
    /// selection move would otherwise spawn a thread and a git sweep per
    /// keypress while a key is held, and every answer but the last is dropped as
    /// stale on arrival anyway.
    pub fn spawn_changed_files_refresh(&self, worktree: PathBuf) {
        let queue = Arc::clone(&self.changed_files_refresh);
        let worktree_if_unspawned = worktree.clone();
        if !lock_changed_files_queue(&queue).request(worktree) {
            // A worker is already reading; it will pick this request up next.
            return;
        }
        let queue_for_worker = Arc::clone(&queue);
        let spawned = self.spawn_loop_worker(
            LoopWorkerSpec {
                label: "changed-files-refresh".into(),
                feature: "the changed-files list".into(),
                // Spawned per request, and the queue flag is released below, so
                // the next refresh spawns one again.
                remedy: crate::poller_status::REMEDY_NEXT_CHANGED_FILES_REFRESH.into(),
            },
            move |tx| {
                let (path, read) = {
                    let mut queue = lock_changed_files_queue(&queue_for_worker);
                    let Some(path) = queue.next_request() else {
                        // Nothing queued: the flag is cleared under the same
                        // lock the next requester takes, so the worker can exit
                        // without a request slipping through the gap.
                        return LoopControl::Break;
                    };
                    (path, queue.start_read())
                };
                // The failure's text reaches the status line and the browsers,
                // so it is redacted of the worktree's path in both the form it
                // was given and the one git may resolve it to, resolved here on
                // the worker. The unredacted chain still goes to dux.log.
                let outcome = crate::changes_lane::request_changed_files(&path).map_err(|e| {
                    crate::logger::error(&format!(
                        "changed-files refresh failed for {}: {e:#}",
                        path.display()
                    ));
                    let canonical = std::fs::canonicalize(&path).ok();
                    crate::git::redact_resolved_worktree_path(
                        &e.to_string(),
                        &path,
                        canonical.as_deref(),
                    )
                });
                if tx
                    .send(WorkerEvent::ChangedFilesReady {
                        outcome,
                        worktree: path,
                        read,
                    })
                    .is_err()
                {
                    // Receiver dropped, the app is shutting down.
                    lock_changed_files_queue(&queue_for_worker).abandon();
                    return LoopControl::Break;
                }
                LoopControl::Continue
            },
        );
        if !spawned {
            // The thread never started, so nothing will ever clear the flag.
            // Release it or every later refresh silently waits on a worker that
            // does not exist.
            lock_changed_files_queue(&queue).abandon();
            // And answer for it, so a refresh the surface is waiting on (and
            // showing a busy for) gets its outcome.
            let _ = self.worker_tx.send(WorkerEvent::ChangedFilesReady {
                outcome: Err(
                    "dux could not start a worker thread to read the changed files".to_string(),
                ),
                worktree: worktree_if_unspawned,
                read: lock_changed_files_queue(&queue).start_read(),
            });
        }
    }

    /// The poller polls a WORKTREE, and dux does not get to decide how long
    /// reading one takes. On a fast repository the answer is the plain
    /// interval, unchanged. On a repository where a sweep takes longer than the
    /// interval, waiting only the interval means git runs almost continuously,
    /// and a poller is not supposed to be a load generator: so the wait is at
    /// least as long as the sweep that preceded it, which holds git to at most
    /// half the time whatever the repository does.
    ///
    /// The wait is capped so one pathological sweep (an NFS stall, a repository
    /// mid-`gc`) cannot park the panel for as long as it took: past the cap the
    /// backpressure has made its point.
    pub fn spawn_changed_files_poller(&self) {
        // Idempotent: a long-lived poller must never be duplicated. The flip
        // hands a live engine to the other surface, which re-calls this; a
        // second call is a no-op. `swap` is the atomic test-and-set.
        if self
            .changed_files_poller_started
            .swap(true, Ordering::Relaxed)
        {
            return;
        }
        let watched = Arc::clone(&self.watched_worktree);
        let has_agent = Arc::clone(&self.has_active_processes);
        let reads = Arc::clone(&self.changed_files_refresh);
        // How long the last sweep took, so the next wait can be paced against
        // it. Zero until one has run, which leaves the first wait at the plain
        // interval.
        let mut last_sweep = Duration::ZERO;
        self.spawn_loop_worker(
            LoopWorkerSpec {
                label: crate::poller_status::CHANGED_FILES_LABEL.into(),
                feature: crate::poller_status::CHANGED_FILES_FEATURE.into(),
                // Started once, at boot, behind a test-and-set flag.
                remedy: crate::poller_status::REMEDY_RESTART_DUX.into(),
            },
            move |tx| {
                let interval = if has_agent.load(Ordering::Relaxed) {
                    Duration::from_secs(2)
                } else {
                    Duration::from_secs(10)
                };
                thread::sleep(changed_files_poll_delay(interval, last_sweep));
                let path = watched_worktree_of(&watched);
                let started = Instant::now();
                let read = lock_changed_files_queue(&reads).start_read();
                // A poll reads only when nothing else holds the worktree's lane;
                // a busy lane is skipped like a failed read, sending nothing,
                // and the next tick asks again.
                let swept = path.as_ref().and_then(|worktree_path| {
                    crate::changes_lane::poll_changed_files(worktree_path)
                });
                last_sweep = if swept.is_some() {
                    started.elapsed()
                } else {
                    Duration::ZERO
                };
                if let Some(worktree_path) = path
                    && let Some(Ok((staged, unstaged))) = swept
                    && tx
                        .send(WorkerEvent::ChangedFilesReady {
                            // The poller only sends what it managed to read: a
                            // transient failure is skipped entirely (the `let
                            // Ok` above), so it never reports one.
                            outcome: Ok((staged, unstaged)),
                            // Tag the event with the worktree it was computed for so a
                            // poll that finished after the watch moved gets dropped
                            // instead of clobbering the current session's files.
                            worktree: worktree_path.clone(),
                            read,
                        })
                        .is_err()
                {
                    return LoopControl::Break; // receiver dropped, app is shutting down
                }
                LoopControl::Continue
            },
        );
    }

    /// List `dir` for the folder browser off the engine thread; the rows arrive
    /// as `BrowserEntriesReady`.
    pub fn spawn_browser_entries(&mut self, dir: &Path) {
        let dir = dir.to_path_buf();
        let dir_for_panic = dir.clone();
        let dir_if_unspawned = dir.clone();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: format!("browser-entries:{}", dir.display()),
                in_flight_key: None,
                // The browser leaves its loading state and says why it has
                // nothing to show, rather than spinning forever or showing an
                // empty folder.
                panic_event: Some(Box::new(move |reason| WorkerEvent::BrowserEntriesReady {
                    entries: Err(format!(
                        "dux could not list {}: the worker listing it stopped \
                             unexpectedly ({reason}). See dux.log.",
                        crate::home_path::shorten_home(&dir_for_panic)
                    )),
                    dir: dir_for_panic,
                })),
            },
            move |tx| {
                let entries = crate::project_browser::browser_entries(&dir);
                crate::logger::debug(&format!(
                    "browser loaded {} with {} entries",
                    dir.display(),
                    entries.len()
                ));
                let _ = tx.send(WorkerEvent::BrowserEntriesReady {
                    dir,
                    entries: Ok(entries),
                });
            },
        );
        // A worker that never started is answered too, so the browser leaves
        // its loading state and says why.
        if matches!(spawned, BackgroundSpawn::SpawnFailed) {
            let _ = self.worker_tx.send(WorkerEvent::BrowserEntriesReady {
                entries: Err(format!(
                    "dux could not list {}: it could not start a worker thread to read it. \
                     Try again in a moment.",
                    crate::home_path::shorten_home(&dir_if_unspawned)
                )),
                dir: dir_if_unspawned,
            });
        }
    }

    /// List `project`'s worktrees for the adopt picker off the engine thread;
    /// they arrive as `ProjectWorktreesReady` under `status_op_id`.
    pub fn spawn_project_worktrees_worker(
        &mut self,
        project: Project,
        status_op_id: Option<String>,
    ) {
        let paths = self.paths.clone();
        let sessions = self.sessions.clone();
        let project_id_for_panic = project.id.clone();
        let status_op_id_for_panic = status_op_id.clone();
        let project_id_if_unspawned = project.id.clone();
        let status_op_id_if_unspawned = status_op_id.clone();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: format!("project-worktrees:{}", project.id),
                in_flight_key: None,
                panic_event: Some(Box::new(move |reason| WorkerEvent::ProjectWorktreesReady {
                    project_id: project_id_for_panic,
                    result: Err(format!("Project-worktrees worker panicked: {reason}")),
                    status_op_id: status_op_id_for_panic,
                })),
            },
            move |tx| {
                let result = crate::git::list_worktrees(Path::new(&project.path))
                    .map(|worktrees| {
                        crate::project_browser::classify_project_worktrees(
                            &project, &paths, &sessions, worktrees,
                        )
                    })
                    .map_err(|err| format!("{err:#}"));
                let _ = tx.send(WorkerEvent::ProjectWorktreesReady {
                    project_id: project.id,
                    result,
                    status_op_id,
                });
            },
        );
        if matches!(spawned, BackgroundSpawn::SpawnFailed) {
            let _ =
                self.worker_tx.send(WorkerEvent::ProjectWorktreesReady {
                    project_id: project_id_if_unspawned,
                    result: Err(
                        "dux could not start a worker thread to list the worktrees".to_string()
                    ),
                    status_op_id: status_op_id_if_unspawned,
                });
        }
    }

    /// List the worktrees the MANAGER may act on for a project (managed, not
    /// the project checkout, dirtiness included).
    ///
    /// Separate from [`Self::spawn_project_worktrees_worker`], which feeds the
    /// adopt picker: that one wants the whole classification (external
    /// worktrees and the project checkout included) and does not pay for a
    /// `git status` per worktree.
    pub fn spawn_manageable_worktrees_worker(
        &mut self,
        project: Project,
        status_op_id: Option<String>,
    ) {
        let paths = self.paths.clone();
        let sessions = self.sessions.clone();
        let ops = self.worktree_ops().clone();
        let busy = self.busy_folders();
        let project_id_for_panic = project.id.clone();
        let status_op_id_for_panic = status_op_id.clone();
        let project_id_if_unspawned = project.id.clone();
        let status_op_id_if_unspawned = status_op_id.clone();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: format!("manageable-worktrees:{}", project.id),
                in_flight_key: None,
                panic_event: Some(Box::new(move |reason| {
                    WorkerEvent::ManageableWorktreesReady {
                        project_id: project_id_for_panic,
                        result: Err(format!("Worktree-manager worker panicked: {reason}")),
                        leftovers: Vec::new(),
                        status_op_id: status_op_id_for_panic,
                    }
                })),
            },
            move |tx| {
                let result = crate::worktree_manager::list_manageable_worktrees_with_busy(
                    &project, &paths, &sessions, &ops, &busy,
                );
                let leftovers = if result.is_ok() {
                    crate::leftover_folders::list_leftover_folders(&project, &paths, &ops, &busy)
                } else {
                    Vec::new()
                };
                let _ = tx.send(WorkerEvent::ManageableWorktreesReady {
                    project_id: project.id,
                    result,
                    leftovers,
                    status_op_id,
                });
            },
        );
        if matches!(spawned, BackgroundSpawn::SpawnFailed) {
            let _ =
                self.worker_tx.send(WorkerEvent::ManageableWorktreesReady {
                    project_id: project_id_if_unspawned,
                    result: Err(
                        "dux could not start a worker thread to list the worktrees".to_string()
                    ),
                    leftovers: Vec::new(),
                    status_op_id: status_op_id_if_unspawned,
                });
        }
    }

    /// Read each project checkout's branch off the engine thread, for the
    /// sidebar.
    pub fn spawn_project_branch_status_checks(&mut self) {
        // Not guarded against re-spawn: each project's check is a one-shot
        // background job (post per-branch events, exit). Re-running on a
        // flip-back is harmless and desirable: a fresh check reflects branch
        // movement that happened while the other surface was active.
        //
        // Snapshot the project list before iterating: `spawn_background_worker`
        // takes `&mut self`, so we cannot hold a borrow of `self.projects`
        // across the per-project spawn calls.
        let projects: Vec<Project> = self
            .projects
            .iter()
            .filter(|project| !project.path_missing)
            .cloned()
            .collect();
        for project in projects {
            let label = format!("project-branch-status:{}", project.id);
            self.spawn_background_worker(
                BackgroundWorkerSpec {
                    label,
                    in_flight_key: None,
                    // `run_project_branch_status_job` posts per-branch events
                    // internally and has no single completion event we could
                    // synthesise on panic. Log-only is the right policy.
                    panic_event: None,
                },
                move |tx| {
                    crate::project_browser::run_project_branch_status_job(project, &tx);
                },
            );
        }
    }

    // -- GitHub PR integration workers --

    /// Arm pull-request work and start its poller, at most once.
    ///
    /// The poller is EXPLICITLY single-instance: [`PrSyncControl::arm`] claims a
    /// slot and this returns without spawning when one is already live. Without
    /// that, every off-to-on transition created another permanent poller, because
    /// the old one reads its kill switch only once per [`PR_SYNC_SLICE_SECS`] and
    /// a fast off-then-on lands inside that window.
    pub(crate) fn spawn_pr_sync_worker(&self) {
        let sessions = Arc::clone(&self.pr_sync_sessions);
        let control = Arc::clone(&self.pr_sync);
        let interval_secs = Arc::clone(&self.pr_poll_interval_secs);
        let inactive_interval_secs = Arc::clone(&self.pr_poll_inactive_interval_secs);
        // Seed the shared intervals from config so the first iteration honors
        // them, and arm BEFORE spawning so the kill switch observes the live
        // state on the first iteration.
        interval_secs.store(
            u64::from(crate::config::effective_pr_poll_interval_seconds(
                self.config.ui.pr_poll_interval_seconds,
            )),
            Ordering::Relaxed,
        );
        inactive_interval_secs.store(
            u64::from(crate::config::effective_pr_poll_inactive_interval_seconds(
                self.config.ui.pr_poll_inactive_interval_seconds,
            )),
            Ordering::Relaxed,
        );
        if !control.arm() {
            // A poller is already live and has just been told to keep going.
            return;
        }
        let control_for_loop = Arc::clone(&control);
        let backoff = Arc::clone(&self.pr_backoff);
        // The SHARED policy, not a snapshot: this loop outlives any number of
        // probes, so it must see a re-probe's answer rather than the one dux
        // held when it started.
        let policy = Arc::clone(&self.gh_probe.policy);
        // Shared with the engine so a poller respawn (a GitHub-availability
        // flip, a config path that re-arms) does not restart the twelve-hour
        // clock from zero. Boot's own one-shot refresh has already covered every
        // entry, so an unset clock starts here rather than sweeping at once.
        let last_inactive_sweep = Arc::clone(&self.pr_inactive_sweep_at);
        let spawned = self.spawn_loop_worker(
            LoopWorkerSpec {
                label: "pr-sync".into(),
                feature: "pull request status updates".into(),
                // The slot is released below, and a config reload or a fresh
                // `gh` probe arms the poller again.
                remedy: crate::poller_status::REMEDY_PR_SYNC.into(),
            },
            move |tx| {
                let secs = interval_secs.load(Ordering::Relaxed);
                // Sleep in short slices so a disable (`enabled=false`) or a
                // retuned interval is observed within a few seconds rather than
                // after a full (up to multi-hour) interval elapses. `0` = the
                // blind poll is disabled; we still nap (events drive updates).
                let nap = if secs == 0 { 60 } else { secs };
                let mut slept = 0u64;
                while slept < nap {
                    let slice = PR_SYNC_SLICE_SECS.min(nap - slept);
                    thread::sleep(Duration::from_secs(slice));
                    slept += slice;
                    if !control_for_loop.poller_should_continue() {
                        // Releases the slot in the same critical section, so a
                        // later enable gets a replacement and a simultaneous
                        // one keeps this loop alive instead.
                        return LoopControl::Break;
                    }
                    if interval_secs.load(Ordering::Relaxed) != secs {
                        // Interval retuned (incl. 0<->N): restart the wait.
                        return LoopControl::Continue;
                    }
                }
                if secs == 0 {
                    return LoopControl::Continue;
                }
                // A working copy that went away since the plan was built is
                // reported once and its agent drops out of the plan on the next
                // rebuild. Without this, every question the sync asks runs git
                // in a directory that is not there, once per cycle, for as long
                // as nobody happens to look at the agent.
                report_missing_pr_sync_worktrees(&sessions, tx);
                // Backed-off hosts are skipped inside run_pr_sync via this
                // snapshot (their sessions keep last-known PRs), so no global
                // pause is needed here.
                let snapshot = backoff
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let policy = policy
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                // An agent in the Inactive tail is on its own, much slower
                // clock: nobody is working in it, nothing on screen is waiting
                // on the answer, and its pull request moves rarely. Most cycles
                // therefore cover the active half alone.
                let scope = pr_sync_scope(
                    &last_inactive_sweep,
                    inactive_interval_secs.load(Ordering::Relaxed),
                );
                // The blind poll: nobody asked, so a dormant agent whose pull
                // request is already closed is left alone until a one-shot
                // trigger looks at it.
                let (results, signals) = crate::gh::run_pr_sync_scoped(
                    &sessions,
                    &snapshot,
                    &policy,
                    crate::gh::SyncTrigger::BlindPoll,
                    scope,
                );
                Self::apply_pr_backoff(&backoff, &signals, tx);
                if !results.is_empty() && tx.send(WorkerEvent::PrStatusReady(results)).is_err() {
                    // Receiver dropped (shutdown). Release the slot anyway, so a
                    // surface flip that reuses the engine can start a fresh one.
                    control_for_loop.poller_stopped();
                    return LoopControl::Break;
                }
                LoopControl::Continue
            },
        );
        if !spawned {
            // The thread never started, so nothing will ever release the slot
            // and pull-request polling would be dead for the process lifetime.
            control.poller_stopped();
        }
    }

    /// Update the shared per-host PR-check backoff from a sync's per-host signals
    /// and surface a keyed, per-host status. The wording and the tone of each
    /// notice come from [`pr_pause_notice`]; a healthy signal clears the host's
    /// pause silently. The notice fires once per pause window (`already_active`).
    /// Only queried hosts appear in `signals`, so a skipped/backed-off host is
    /// never spuriously touched.
    fn apply_pr_backoff(
        shared: &Arc<Mutex<crate::gh::BackoffSnapshot>>,
        signals: &[crate::gh::HostSignal],
        tx: &Sender<WorkerEvent>,
    ) {
        for sig in signals {
            let key = format!("{PR_QUOTA_STATUS_KEY}:{}", sig.host);
            if let Some(notice) = pr_pause_notice(sig, Utc::now()) {
                let until = Instant::now() + notice.pause;
                let already_active = {
                    let mut map = shared
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let already = map.get(&sig.host).is_some_and(|u| Instant::now() < *u);
                    map.insert(sig.host.clone(), until);
                    already
                };
                // Emitted once per pause window (the `already_active` gate),
                // keyed per host. Every tone here self-dismisses on both
                // surfaces, so a pause that resolves on its own never sits on
                // screen as a stuck notice.
                if !already_active {
                    let _ = tx.send(WorkerEvent::CommandWorkerStarted(StatusUpdate::keyed(
                        key,
                        notice.tone,
                        notice.message,
                    )));
                }
            } else {
                // Host is healthy again: clear its backoff so it is queried
                // normally. No "resumed" message: the pause notice already
                // auto-cleared, so a fresh toast now would be stale.
                let mut map = shared
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                map.remove(&sig.host);
            }
        }
    }

    /// A snapshot of which hosts dux may name when it calls `gh`.
    ///
    /// Handed EXPLICITLY to each of the three places a host can enter (a
    /// project's configured address, a pull-request reference the user types,
    /// and a host remembered from a previous pull request) rather than reached
    /// for as a process-global, which is how the name-based heuristic it
    /// replaces ended up duplicated in the first place.
    pub fn github_host_policy(&self) -> crate::gh::GithubHostPolicy {
        self.gh_probe
            .policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Replace the host policy. Only the probe's completion handler does this.
    pub fn set_github_host_policy(&self, policy: crate::gh::GithubHostPolicy) {
        *self
            .gh_probe
            .policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = policy;
    }

    /// A snapshot of each signed-in host's git protocol, as `gh` reports it.
    /// A host with no entry clones over https.
    pub fn github_git_protocols(
        &self,
    ) -> std::collections::BTreeMap<String, crate::gh::GitProtocol> {
        self.gh_probe
            .protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The hosts a typed clone address is read as GitHub's on, for the clone
    /// and for the folder it suggests: `github.com` always, and the hosts the
    /// policy allows only while the GitHub integration is on, so turning it off
    /// takes them away at once rather than at the next probe.
    pub fn clone_github_hosts(&self) -> crate::gh::GithubHosts {
        if self.github_integration_enabled {
            crate::gh::GithubHosts::from_policy(&self.github_host_policy())
        } else {
            crate::gh::GithubHosts::github_com_only()
        }
    }

    /// `gh`'s git protocols for a typed short clone address: none while the
    /// GitHub integration is off, so a short form is cloned over https then.
    pub fn clone_git_protocols(
        &self,
    ) -> std::collections::BTreeMap<String, crate::gh::GitProtocol> {
        if self.github_integration_enabled {
            self.github_git_protocols()
        } else {
            std::collections::BTreeMap::new()
        }
    }

    /// Replace the protocol map. Only the probe's completion handler does this.
    pub fn set_github_git_protocols(
        &self,
        protocols: std::collections::BTreeMap<String, crate::gh::GitProtocol>,
    ) {
        *self
            .gh_probe
            .protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = protocols;
    }

    /// Stop pull-request background work: clear the arm flag so the live poller
    /// ends its loop on its next slice. Called on an explicit disable and on a
    /// DECISIVE `gh` answer that no host works, so work armed from an older,
    /// better answer cannot keep running while the interface says GitHub is
    /// unavailable.
    pub fn disarm_pr_sync(&self) {
        self.pr_sync.disarm();
    }

    pub(crate) fn spawn_initial_pr_refresh(&mut self) {
        self.pr_sync.note_refresh();
        let sessions = Arc::clone(&self.pr_sync_sessions);
        let backoff = Arc::clone(&self.pr_backoff);
        let policy = self.github_host_policy();
        self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "initial-pr-refresh".into(),
                in_flight_key: None,
                // A panic here has no completion event to synthesize; the next
                // poll cycle re-attempts regardless. `apply_pr_backoff` below
                // already surfaces call failures as a keyed warning. Log-only.
                panic_event: None,
            },
            move |tx| {
                let snapshot = backoff
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                // Boot is a one-shot: a pull request closed before the last
                // shutdown may have been reopened since, and this is the pass
                // that notices.
                let (results, signals) = crate::gh::run_pr_sync(
                    &sessions,
                    &snapshot,
                    &policy,
                    crate::gh::SyncTrigger::OneShot,
                );
                Self::apply_pr_backoff(&backoff, &signals, &tx);
                if !results.is_empty() {
                    let _ = tx.send(WorkerEvent::PrStatusReady(results));
                }
            },
        );
    }

    /// Gather the process trees the resource monitor should report on: every
    /// live agent tab and companion terminal. The worker aggregates the full
    /// process tree under each root pid.
    ///
    /// Each target carries the spine id it was resolved from (a tab id, or a
    /// terminal id) so a surface can join a sampled row back to the row it
    /// renders. `label` is for display only and must never be parsed back into
    /// its parts: a title containing `): ` would break the parse, and two agents
    /// may share a title.
    pub fn resource_monitor_targets(&self) -> Vec<ResourceTarget> {
        let mut targets = Vec::new();
        // `providers` is keyed by tab id. Iterate it so every live tab's process
        // is a target, not just one per session.
        for (tab_id, pty) in &self.providers {
            let Some(pid) = pty.child_process_id() else {
                continue;
            };
            if let Some(session) = self.session_for_slot_tab(tab_id) {
                // session-slot tab.
                let title = session.display_label();
                let provider = self.running_provider_for(session);
                targets.push(ResourceTarget {
                    id: tab_id.as_str().to_string(),
                    kind: ResourceKind::Agent,
                    label: format!("Agent ({}): {title}", provider.as_str()),
                    pid,
                });
            } else if let Some(tab) = self.agent_tabs.get(tab_id) {
                // extra tab: resolve its owning session for a readable label.
                let title = self
                    .sessions
                    .iter()
                    .find(|s| s.id == tab.session_id)
                    .map_or_else(
                        || tab.session_id.clone(),
                        super::model::AgentSession::display_label,
                    );
                let provider = self
                    .running_provider_pins
                    .get(tab_id)
                    .cloned()
                    .unwrap_or_else(|| tab.provider.clone());
                targets.push(ResourceTarget {
                    id: tab_id.as_str().to_string(),
                    kind: ResourceKind::Agent,
                    label: format!("Tab ({}): {title}", provider.as_str()),
                    pid,
                });
            }
        }
        for (terminal_id, terminal) in &self.companion_terminals {
            if let Some(pid) = terminal.client.child_process_id() {
                let label = match &terminal.foreground_cmd {
                    Some(cmd) => format!("Terminal ({cmd}): {}", terminal.label),
                    None => format!("Terminal: {}", terminal.label),
                };
                targets.push(ResourceTarget {
                    id: terminal_id.clone(),
                    kind: ResourceKind::Terminal,
                    label,
                    pid,
                });
            }
        }
        targets
    }

    /// Sample the resource monitor's process trees off the engine thread,
    /// unless a sample is already running.
    pub fn spawn_resource_stats_worker(&mut self) {
        // The resource monitor refreshes itself periodically; an
        // already-in-flight refresh is a silent skip rather than a
        // user-visible warning, so we short-circuit before invoking the
        // primitive's already-running path.
        if self.is_in_flight(&InFlightKey::ResourceStats) {
            return;
        }
        let targets = self.resource_monitor_targets();
        // Hand the worker the long-lived collector rather than a fresh one: the
        // CPU reading is a delta against the previous sample's refresh.
        let collector = Arc::clone(&self.resource_collector);
        let reaction = self.spawn_command_worker(
            CommandWorkerSpec {
                label: "resource-stats".into(),
                in_flight_key: Some(InFlightKey::ResourceStats),
                busy_status: None,
                already_running_status: None,
                panic_event: Some(Box::new(|_reason| {
                    // No error variant exists for resource stats; an empty
                    // refresh is the most defensible signal: the in-flight
                    // key clears and the next refresh runs normally.
                    WorkerEvent::ResourceStatsReady(Vec::new(), false)
                })),
            },
            move |tx| {
                // Poison-tolerant: the collector is a plain sampler whose only
                // state is sysinfo's process snapshot, re-established by the very
                // next refresh, so recovering the guard beats propagating a panic
                // into every later sample.
                let mut collector = collector
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let (rows, was_baseline) = collector.sample(&targets);
                let _ = tx.send(WorkerEvent::ResourceStatsReady(rows, was_baseline));
            },
        );
        // Historical signature is `&mut self` → `()`. The primitive returns
        // `EventReaction::Nothing` on the happy path. Forward the rare
        // synchronous spawn failure through the worker channel so the
        // status line still surfaces it via the existing
        // `CommandWorkerStarted` handler.
        if let EventReaction::Status(status) = reaction {
            let _ = self
                .worker_tx
                .send(WorkerEvent::CommandWorkerStarted(status));
        }
    }

    /// Trigger a foreground PR check (agent brought to the foreground): the same
    /// single-session check as [`Self::spawn_pr_check_for_session`] but with the
    /// tighter [`PR_FOREGROUND_DEBOUNCE`] window, so focusing an agent shows
    /// fresh data.
    ///
    /// It carries the FOCUS trigger, which is what keeps tabbing down a sidebar
    /// of finished agents from spawning a `gh` process per agent passed: a
    /// terminal pull request on an exited agent is answered from SQLite here and
    /// re-queried on the deliberate triggers instead.
    pub fn spawn_foreground_pr_check(&mut self, session_id: &str) -> bool {
        self.spawn_pr_check_for_session_with(
            session_id,
            PR_FOREGROUND_DEBOUNCE,
            crate::gh::SyncTrigger::Focus,
        )
    }

    /// Read the pull-request preferences into `pr_prefs`. On failure the
    /// preferences already in memory stand, the sync adds no pull request
    /// until they read, and a retry is scheduled. Answers whether the read
    /// succeeded.
    fn read_pr_prefs(&mut self) -> bool {
        match self.session_store.load_pr_prefs() {
            Ok(mut prefs) => {
                for id in &self.pr_unsaved {
                    match self.pr_prefs.get(id) {
                        Some(held) => prefs.insert(id.clone(), held.clone()),
                        None => prefs.remove(id),
                    };
                }
                for id in self.pr_prefs.keys().chain(prefs.keys()) {
                    if self.pr_prefs.get(id) != prefs.get(id) {
                        *self.pr_revision.entry(id.clone()).or_default() += 1;
                    }
                }
                self.pr_prefs = prefs;
                self.pr_prefs_retry_at = None;
                true
            }
            Err(err) => {
                crate::logger::warn(&format!(
                    "[gh-integration] could not load pull-request preferences, so no pull \
                     request is added to an agent until they load; retrying in {}s: {err:#}",
                    PR_PREFS_RETRY.as_secs(),
                ));
                self.pr_prefs_retry_at = Some(Instant::now() + PR_PREFS_RETRY);
                false
            }
        }
    }

    /// The pull request an agent shows: the first in its order, the one the
    /// banner, the badge and the command line all name. `None` when it shows
    /// none.
    pub fn shown_pr(&self, session_id: &str) -> Option<&crate::model::AgentPr> {
        crate::pr_list::shown(
            self.agent_prs.get(session_id)?,
            self.pr_sort_mode(session_id),
            self.finished_prs(),
        )
    }

    /// Whether finished pull requests step aside for live ones, from
    /// `[ui] hide_finished_pull_requests`.
    pub fn finished_prs(&self) -> crate::pr_list::FinishedPrs {
        self.config.ui.hide_finished_pull_requests.into()
    }

    /// How an agent's pull requests are ordered.
    pub fn pr_sort_mode(&self, session_id: &str) -> crate::pr_list::PrSortMode {
        self.pr_prefs
            .get(session_id)
            .map_or_default(|prefs| prefs.sort_mode)
    }

    /// A pull request the user attached to an agent, if any.
    pub fn attached_pr(&self, session_id: &str) -> Option<&crate::model::AgentPr> {
        self.agent_prs
            .get(session_id)?
            .iter()
            .find(|row| row.attached)
    }

    /// Make an agent's pull requests `rows` in memory, moving its revision
    /// when they differ. An empty list keeps the agent's entry, because an
    /// entry is what says memory holds the agent: a change that took away
    /// its last pull request and could not be saved must not be read back
    /// from the session database by the next change.
    pub(crate) fn set_agent_prs(&mut self, session_id: &str, rows: Vec<crate::model::AgentPr>) {
        let current = self
            .agent_prs
            .get(session_id)
            .map_or(&[][..], Vec::as_slice);
        if current == rows.as_slice() {
            return;
        }
        self.agent_prs.insert(session_id.to_string(), rows);
        *self.pr_revision.entry(session_id.to_string()).or_default() += 1;
    }

    /// Make an agent's pull-request preferences `prefs` in memory, moving its
    /// revision when they differ.
    pub(crate) fn set_pr_prefs(&mut self, session_id: &str, prefs: crate::model::PrPrefs) {
        if self.pr_prefs.get(session_id) == Some(&prefs) {
            return;
        }
        self.pr_prefs.insert(session_id.to_string(), prefs);
        *self.pr_revision.entry(session_id.to_string()).or_default() += 1;
    }

    /// Forget every agent's pull requests and own repository in memory, as
    /// switching the GitHub integration off does. The rows stay in the session
    /// database; the next pull-request sync reads each repository again.
    pub fn clear_agent_prs(&mut self) {
        // What memory held is gone with it, so the store is the truth again.
        self.pr_unsaved.clear();
        for (id, rows) in self.agent_prs.drain() {
            if !rows.is_empty() {
                *self.pr_revision.entry(id).or_default() += 1;
            }
        }
        for id in self.pr_own_repos.drain().map(|(id, _)| id) {
            *self.pr_revision.entry(id).or_default() += 1;
        }
    }

    /// The repository the agent list's search finds `session_id` by: the one
    /// the pull-request sync last read when there is one, else the one read
    /// from the checkout's `origin`.
    #[must_use]
    pub fn search_repository(&self, session_id: &str) -> Option<&crate::git::GitHubRemote> {
        self.pr_own_repos
            .get(session_id)
            .or_else(|| self.checkout_repos.get(session_id))
    }

    /// Every pull request `session_id` has, as the agent list's search reads
    /// them: the shown ones in the agent's order, then the hidden ones, each
    /// named the way the browser's view names it.
    #[must_use]
    pub fn search_pull_requests(
        &self,
        session_id: &str,
    ) -> Vec<crate::agent_search::SearchPullRequest<'_>> {
        let rows = self
            .agent_prs
            .get(session_id)
            .map_or(&[][..], Vec::as_slice);
        let own = pull_requests::OwnRepository::of(self.pr_own_repos.get(session_id), rows);
        let ordered =
            crate::pr_list::order(rows, self.pr_sort_mode(session_id), self.finished_prs());
        let shown = ordered.visible.iter().map(|pr| (pr, false));
        let hidden = ordered.hidden.iter().map(|pr| (pr, true));
        shown
            .chain(hidden)
            .map(|(pr, hidden)| crate::agent_search::SearchPullRequest {
                repository: crate::agent_search::SearchRepository {
                    host: &pr.host,
                    owner_repo: &pr.owner_repo,
                },
                number: pr.number,
                hidden,
                in_own_repository: own.holds(pr),
            })
            .collect()
    }

    /// Read, on a worker, the repository `session_id`'s checkout names as its
    /// `origin`, for the agent list's search. Asks nothing of GitHub. A
    /// standalone agent's folder is not read.
    pub(crate) fn spawn_checkout_repository_read(&mut self, session_id: &str) {
        let Ok(managed) = self.branch_git_workspace(
            session_id,
            "reading the repository",
            STANDALONE_ADD_AS_PROJECT_REMEDY,
        ) else {
            return;
        };
        let checkout = PathBuf::from(&managed.worktree_path);
        let session_id = session_id.to_string();
        self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: format!("checkout-repository-read:{session_id}"),
                in_flight_key: None,
                // A panic leaves the repository unknown, which only means the
                // search does not find the agent by it. Log-only.
                panic_event: None,
            },
            move |tx| {
                let remote = match crate::git::origin_repository(&checkout) {
                    crate::git::OriginRead::Found(remote) => Some(remote),
                    crate::git::OriginRead::NoOrigin => None,
                    crate::git::OriginRead::Unreadable(why) => {
                        crate::logger::warn(&format!(
                            "could not read agent {session_id}'s repository from its checkout's origin, so the agent list's search cannot find it by repository: {why}"
                        ));
                        None
                    }
                };
                let _ = tx.send(WorkerEvent::CheckoutRepositoryRead { session_id, remote });
            },
        );
    }

    /// Re-read an agent's branch list after a write to it, moving its
    /// revision when it changed.
    pub(crate) fn refresh_branch_history(&mut self, session_id: &str) {
        match self.session_store.load_branch_history(session_id) {
            Ok(history) => {
                if self.branch_histories.get(session_id) == Some(&history) {
                    return;
                }
                if history.is_empty() {
                    self.branch_histories.remove(session_id);
                } else {
                    self.branch_histories
                        .insert(session_id.to_string(), history);
                }
                *self.pr_revision.entry(session_id.to_string()).or_default() += 1;
            }
            Err(err) => crate::logger::warn(&format!(
                "could not re-read the branch history of agent {session_id}: {err:#}"
            )),
        }
    }

    /// Read the pull-request preferences again when a failed read's retry is
    /// due, and on success rebuild the sync plan they held back. Called once
    /// per tick with the `gh` re-probe schedule.
    fn retry_unread_pr_prefs(&mut self) {
        if self.pr_prefs_retry_at.is_none_or(|at| Instant::now() < at) {
            return;
        }
        if self.read_pr_prefs() {
            self.seed_pull_requests_from_store();
            self.update_pr_sync_sessions();
        }
    }

    /// Load every agent's branch list, and, with the GitHub integration on,
    /// its pull requests and their preferences, so a startup shows
    /// pull-request badges immediately, before the first network poll and
    /// even when `gh` is unavailable.
    pub fn seed_pull_requests_from_store(&mut self) {
        match self.session_store.load_all_branch_histories() {
            Ok(histories) => {
                for id in self.branch_histories.keys().chain(histories.keys()) {
                    if self.branch_histories.get(id) != histories.get(id) {
                        *self.pr_revision.entry(id.clone()).or_default() += 1;
                    }
                }
                self.branch_histories = histories;
            }
            Err(err) => crate::logger::warn(&format!(
                "could not load the agents' branch histories: {err:#}"
            )),
        }
        if !self.github_integration_enabled {
            return;
        }
        // An unreadable preferences table holds detection off (see
        // `pr_prefs_retry_at`) but not the badges: whether a pull request is
        // out of sight is recorded on its own row.
        self.read_pr_prefs();
        let mut stored = match self.session_store.load_agent_prs() {
            Ok(stored) => stored,
            Err(err) => {
                crate::logger::warn(&format!(
                    "[gh-integration] could not load stored pull requests: {err:#}"
                ));
                return;
            }
        };
        // An agent both in memory and in the store is visited once: a second
        // visit would find its rows already taken and clear them.
        let ids: std::collections::BTreeSet<String> = self
            .agent_prs
            .keys()
            .chain(stored.keys())
            .filter(|id| !self.pr_unsaved.contains(*id))
            .cloned()
            .collect();
        for id in ids {
            let rows = stored.remove(&id).unwrap_or_default();
            self.set_agent_prs(&id, rows);
        }
        let shown = self
            .agent_prs
            .keys()
            .filter(|id| self.shown_pr(id).is_some())
            .count();
        if shown > 0 {
            crate::logger::info(&format!(
                "[gh-integration] seeded {shown} PR statuses from database",
            ));
        }
    }

    /// Check an agent's pull request for the branch it is on now, because that
    /// branch just changed (a rename or a drift). When a check that is still
    /// running, or the debounce it started, refuses this one, the agent is owed
    /// it: [`Self::retry_owed_branch_check`] dispatches it once the running
    /// check finishes, and a timer when the debounce window passes. A refusal
    /// for a lasting reason (GitHub unavailable, a standalone agent,
    /// a missing working copy) owes nothing.
    pub(crate) fn request_branch_pr_check(&mut self, session_id: &str) {
        if self.spawn_pr_check_for_session(session_id, PR_CHECK_MIN_INTERVAL) {
            self.pr_branch_checks_owed.remove(session_id);
            return;
        }
        let in_flight = self.is_in_flight(&InFlightKey::PrCheck(session_id.to_string()));
        let debounce_left = self
            .pr_last_checked
            .get(session_id)
            .map(|last| PR_CHECK_MIN_INTERVAL.saturating_sub(last.elapsed()))
            .filter(|left| !left.is_zero());
        if !in_flight && debounce_left.is_none() {
            self.pr_branch_checks_owed.remove(session_id);
            return;
        }
        self.pr_branch_checks_owed.insert(session_id.to_string());
        // A running check is answered by its own completion; only a debounce
        // needs a clock.
        if let (false, Some(left)) = (in_flight, debounce_left) {
            let due = session_id.to_string();
            self.spawn_background_worker(
                BackgroundWorkerSpec {
                    label: format!("pr-check-owed:{session_id}"),
                    in_flight_key: None,
                    // A lost timer leaves the agent to the poll, as before.
                    panic_event: None,
                },
                move |tx| {
                    thread::sleep(left);
                    let _ = tx.send(WorkerEvent::PrCheckOwedDue(due));
                },
            );
        }
    }

    /// Dispatch the check an agent is owed, if it is still owed one. Called
    /// when its running check finishes and when its debounce timer fires.
    pub(crate) fn retry_owed_branch_check(&mut self, session_id: &str) {
        if self.pr_branch_checks_owed.contains(session_id) {
            self.request_branch_pr_check(session_id);
        }
    }

    /// The name an explicit rename gave the branch dux minted for this agent,
    /// if one did. See [`crate::model::AgentSession::branch_minted_at`].
    pub(crate) fn minted_branch_rename(&self, session_id: &str) -> Option<String> {
        self.session_store
            .load_minted_branch_rename(session_id)
            .unwrap_or_else(|err| {
                crate::logger::warn(&format!(
                    "could not read the minted branch rename for {session_id}: {err:#}"
                ));
                None
            })
    }

    /// Trigger a single-session pull-request check for a deliberate event (an
    /// agent being created, its branch being renamed or drifting, an agent
    /// exit, the user asking), unless it was checked more
    /// recently than `min_interval` ago. Those pass [`PR_CHECK_MIN_INTERVAL`];
    /// foreground focus goes through [`Self::spawn_foreground_pr_check`], which
    /// carries the tighter [`PR_FOREGROUND_DEBOUNCE`] and its own sync trigger.
    ///
    /// The timestamp is recorded before the worker thread is spawned, so a burst
    /// of triggers within one event-loop tick, before the first worker's
    /// `PrStatusReady` has been processed, cannot bypass the rate limit and
    /// spawn concurrent `gh` subprocesses.
    ///
    /// Reports whether a check was actually dispatched, so a caller that must
    /// not silently lose one can retry.
    pub fn spawn_pr_check_for_session(&mut self, session_id: &str, min_interval: Duration) -> bool {
        self.spawn_pr_check_for_session_with(
            session_id,
            min_interval,
            crate::gh::SyncTrigger::OneShot,
        )
    }

    /// [`Self::spawn_pr_check_for_session`] with the trigger named. Only the
    /// foreground check passes anything but `OneShot`; see [`crate::gh::SyncTrigger`].
    fn spawn_pr_check_for_session_with(
        &mut self,
        session_id: &str,
        min_interval: Duration,
        trigger: crate::gh::SyncTrigger,
    ) -> bool {
        if !self.github_integration_enabled
            || !matches!(self.gh_status, crate::model::GhStatus::Available)
        {
            return false;
        }
        // Don't stack concurrent gh subprocesses for the same session: a call can
        // run up to GH_CALL_TIMEOUT, which exceeds the debounce, so guard on an
        // in-flight check before the debounce stamp (a skipped call must not push
        // the debounce forward). Backed-off hosts are skipped inside the sync
        // itself (per-host), so no host check is needed here.
        if self.is_in_flight(&InFlightKey::PrCheck(session_id.to_string())) {
            return false;
        }
        // A standalone agent has no branch, so there is no pull request to
        // check for. Refused HERE rather than only in the batched enumerator
        // because several triggers route straight into this one-shot,
        // and refused BEFORE the debounce stamp below so a skipped agent never
        // records a check that did not happen.
        if !self
            .sessions
            .iter()
            .any(|s| s.id == session_id && s.supports_branch_git())
        {
            return false;
        }
        // A working copy that is gone is skipped in the same place and for the
        // same reason: the check runs git in that directory.
        if self.working_copy_missing(session_id) {
            return false;
        }
        // Rate-limit: skip if checked more recently than `min_interval` ago.
        if let Some(last) = self.pr_last_checked.get(session_id)
            && last.elapsed() < min_interval
        {
            return false;
        }
        self.pr_last_checked
            .insert(session_id.to_string(), Instant::now());
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            return false;
        };
        // The workspace gate above already refused a standalone id, so a
        // managed workspace is guaranteed here.
        let Some(entry) =
            self.pr_sync_entry(session, self.minted_branch_rename(session_id).as_deref())
        else {
            return false;
        };
        let label = format!("pr-check:{}", entry.session_id);
        let backoff = Arc::clone(&self.pr_backoff);
        let policy = self.github_host_policy();
        let abort_sid = entry.session_id.clone();
        self.spawn_background_worker(
            BackgroundWorkerSpec {
                label,
                in_flight_key: Some(InFlightKey::PrCheck(entry.session_id.clone())),
                // On panic, clear the in-flight key without wiping the badge (a
                // synthesized `PrStatusReady(None)` would). The next trigger
                // re-attempts.
                panic_event: Some(Box::new(move |_reason| {
                    WorkerEvent::PrCheckAborted(abort_sid.clone())
                })),
            },
            move |tx| {
                let snapshot = backoff
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                let (result, signals) =
                    crate::gh::check_pr_for_entry(&entry, &snapshot, &policy, trigger);
                // Event-driven checks feed the shared backoff too, so a sustained
                // failure arms the pause (and clears it on recovery) even when the
                // blind poll is disabled.
                Self::apply_pr_backoff(&backoff, &signals, &tx);
                let _ = tx.send(WorkerEvent::PrStatusReady(vec![result]));
            },
        );
        true
    }
}

impl Engine {
    /// Move a session's status, persist it, and report whether it actually
    /// moved.
    ///
    /// A status move can take a session into or out of the Inactive tail, which
    /// is what decides which clock its pull request is polled on, so a caller
    /// that moves one owes the plan a rebuild. It is NOT done here: this is
    /// called in loops over a whole workspace at boot and at shutdown, and a
    /// rebuild per call would read the pull-request table once per agent.
    /// Callers that move ONE session call [`Self::update_pr_sync_sessions`]
    /// themselves; the loops call it once when they are done. The boolean is
    /// what lets a loop skip the rebuild when nothing moved.
    pub fn mark_session_status(&mut self, session_id: &str, status: SessionStatus) -> bool {
        let mut changed = false;
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|candidate| candidate.id == session_id)
        {
            if session.status == status {
                return false;
            }
            session.status = status;
            session.updated_at = Utc::now();
            changed = true;
            if let Err(err) = self.session_store.upsert_session(session) {
                crate::logger::error(&format!(
                    "failed to persist session status update for {}: {err}",
                    session.id,
                ));
            }
        }
        changed
    }

    /// Record whether the agent should be running when dux next starts, and
    /// save it.
    pub fn mark_session_desired_running(
        &mut self,
        session_id: &str,
        desired_state: crate::model::DesiredRunning,
    ) {
        let desired = desired_state.is_running();
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|candidate| candidate.id == session_id)
        {
            if session.desired_running == desired {
                return;
            }
            session.desired_running = desired;
            session.updated_at = Utc::now();
            if let Err(err) = self.session_store.upsert_session(session) {
                crate::logger::error(&format!(
                    "failed to persist session desired_running for {}: {err}",
                    session.id,
                ));
            }
        } else if let Err(err) = self
            .session_store
            .set_desired_running(session_id, desired_state)
        {
            crate::logger::error(&format!(
                "failed to persist desired_running override for {session_id}: {err}",
            ));
        }
    }

    /// Record that `provider` has launched in this session's worktree. Takes the
    /// launched provider explicitly (rather than reading `session.provider`) so a
    /// extra tab that ran a *different* provider than the session default still
    /// records directory-scoped resume state under the provider that actually ran.
    pub fn mark_session_provider_started(&mut self, session_id: &str, provider: &ProviderKind) {
        let Some(session) = self
            .sessions
            .iter_mut()
            .find(|candidate| candidate.id == session_id)
        else {
            return;
        };

        if !session.mark_provider_started(provider) {
            return;
        }

        session.updated_at = Utc::now();
        if let Err(err) = self.session_store.upsert_session(session) {
            crate::logger::error(&format!(
                "failed to persist provider_started state for {}: {err}",
                session.id,
            ));
        }
    }

    /// Refreshes the shared session snapshot used by the branch-sync background
    /// worker.
    pub fn update_branch_sync_sessions(&self) {
        {
            let mut guard = self
                .branch_sync_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // A standalone agent has no branch to keep in step with, and
            // its folder may not be a repository at all, so it is never
            // enrolled: `filter_map` over the branch identity is the gate and
            // the projection in one, so there is no arm that could enrol one
            // with an empty branch name. A managed agent whose working copy is
            // gone is skipped for the same reason a plain folder is: there is
            // no directory to run in.
            *guard = self
                .sessions
                .iter()
                .filter(|s| !self.working_copy_missing(&s.id))
                .filter_map(|s| {
                    let managed = s.workspace.as_managed()?;
                    let history = self
                        .session_store
                        .load_branch_history(&s.id)
                        .unwrap_or_default();
                    let unidentified_birth = (managed.branch_provenance
                        == crate::model::BranchProvenance::CreatedByDux)
                        .then(|| {
                            history
                                .iter()
                                .find(|entry| entry.born_here && entry.identity.is_none())
                                .map(|entry| entry.name.clone())
                        })
                        .flatten();
                    let recorded_tips = history
                        .iter()
                        .filter(|entry| entry.identity.is_none())
                        .filter_map(|entry| Some((entry.name.clone(), entry.tip.clone()?)))
                        .collect();
                    Some(BranchSyncEntry {
                        session_id: s.id.clone(),
                        worktree_path: managed.worktree_path.clone(),
                        branch_name: managed.branch_name.clone(),
                        created_at: s.created_at,
                        unidentified_birth,
                        recorded_tips,
                    })
                })
                .collect();
        }
    }

    /// The decision half of [`Engine::rename_agent`]: validate the requested
    /// name, enforce the single-rename overlap guard, write the display title
    /// optimistically (and persist it), then decide whether a git branch
    /// rename is actually needed. When it is, stash the expected branches so
    /// the branch-sync poller can tell the user's own in-progress rename from
    /// unrelated external drift, and return the parameters the worker hands to
    /// `git::rename_branch`. An empty name clears the custom title.
    ///
    /// The engine does not mark the rename in-flight here: that marker belongs
    /// to the worker spawn, so the title-only and no-op paths, which never
    /// dispatch, leave no dangling marker.
    pub(crate) fn prepare_branch_rename(
        &mut self,
        session_id: &str,
        new_name: &str,
        branch: BranchRename,
    ) -> BranchRenamePlan {
        let rename_branch = branch == BranchRename::AlsoTheBranch;
        let name = new_name.trim().to_string();
        if let Some(rejection) = self.branch_rename_rejection(session_id, &name, branch) {
            return BranchRenamePlan::Rejected(rejection);
        }
        // A worktree being removed (or deleted or moved) takes no rename:
        // nothing new may start in a folder that is about to go. A branch
        // rename holds its worktree until its completion lands, so a removal
        // that begins meanwhile waits for it and then deletes the branch by
        // its new name; the hold is taken here, checked and held in one step
        // under the registry's lock, before anything changes, and a refusal
        // is said out loud. A title-only rename starts nothing in the folder
        // and holds nothing.
        let managed = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.workspace.as_managed())
            .cloned();
        if let Some(managed) = &managed {
            let renames_the_branch =
                rename_branch && !name.is_empty() && name != managed.branch_name;
            let refused = if renames_the_branch {
                self.hold_path_for_in_flight(
                    &InFlightKey::BranchRename(session_id.to_string()),
                    &managed.worktree_path,
                    crate::worktree_ops::WorktreeOpKind::BranchRename,
                )
                .is_err()
            } else {
                self.worktree_ops().is_being_removed(&managed.worktree_path)
            };
            if refused {
                return BranchRenamePlan::Rejected(BranchRenameRejection::WorktreeBeingRemoved);
            }
        }

        // Capture the previous title before mutating, in case a failed branch
        // rename has to revert it.
        let previous_title = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.title.clone());

        // Always update the display title immediately (optimistic write). An
        // empty name stores no custom title, so the label follows the branch
        // (or folder) again, and so does the branch's own name, whichever way
        // the box is: a title that only copies the branch name would stop
        // following it the next time the branch moves.
        if !self.sessions.iter().any(|s| s.id == session_id) {
            return BranchRenamePlan::Noop;
        }
        let names_the_branch = managed.as_ref().is_some_and(|m| m.branch_name == name);
        let title = (!name.is_empty() && !names_the_branch).then(|| name.clone());
        let renames_the_branch =
            rename_branch && managed.is_some() && !name.is_empty() && !names_the_branch;
        if title == previous_title && !renames_the_branch {
            return BranchRenamePlan::Unchanged;
        }
        if let Err(err) = self.write_session_title(session_id, title) {
            // Nothing was renamed: put the old name back and let go of the
            // worktree held for a branch rename that will not run.
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                session.title = previous_title;
            }
            self.clear_in_flight(&InFlightKey::BranchRename(session_id.to_string()));
            return BranchRenamePlan::NotSaved(format!("{err:#}"));
        }

        if name.is_empty() {
            return BranchRenamePlan::TitleCleared;
        }

        if !rename_branch {
            // Title-only change: the branch stays, but branch-sync display
            // should refresh (matches the pre-extraction `else` arm).
            return BranchRenamePlan::TitleWritten {
                name,
                sync_branches: true,
            };
        }

        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            // The session vanished before we could resolve its branch (the
            // optimistic write above also found nothing). Nothing to dispatch.
            return BranchRenamePlan::Noop;
        };
        // A standalone agent has no branch, so renaming it is a title
        // change and nothing more. The caller already wrote the title
        // optimistically above, so there is simply nothing to dispatch.
        let Some(managed) = session.workspace.as_managed() else {
            return BranchRenamePlan::TitleWritten {
                name,
                sync_branches: false,
            };
        };
        let old_branch = managed.branch_name.clone();
        if names_the_branch {
            // The branch already carries this name, so there is nothing to
            // rename and nothing to sync; the write above left the label
            // following the branch, exactly as a completed rename leaves it.
            return BranchRenamePlan::TitleWritten {
                name,
                sync_branches: false,
            };
        }
        let worktree_path = managed.worktree_path.clone();
        // Held above, before the title was written.

        // Stash the expected branches so `BranchSyncReady` can distinguish our
        // own in-progress rename (silently skip) from an unrelated external
        // change landing mid-rename (log it). Cleared alongside the in-flight
        // marker in `BranchRenameCompleted`, or by `revert_optimistic_rename`
        // on a spawn failure.
        self.rename_expected.insert(
            session_id.to_string(),
            RenameExpectation {
                old_branch: old_branch.clone(),
                new_branch: name.clone(),
            },
        );

        BranchRenamePlan::RenameBranch(BranchRenameDispatch {
            session_id: session_id.to_string(),
            worktree_path,
            old_branch,
            new_branch: name,
            previous_title,
        })
    }

    /// Why a rename may not start before anything is touched: the name is
    /// empty while the branch is to be renamed too, the name is not a valid
    /// agent name, or a rename of this agent is already running. `name` is
    /// already trimmed.
    fn branch_rename_rejection(
        &self,
        session_id: &str,
        name: &str,
        branch: BranchRename,
    ) -> Option<BranchRenameRejection> {
        let branch_named = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_none_or(crate::model::AgentSession::supports_branch_git);
        if name.is_empty() {
            // An empty name resets the label to the branch (or, for a
            // standalone agent, the folder) name. A branch cannot be renamed
            // to nothing, so asking for both at once is refused rather than
            // quietly doing only the reset.
            if branch == BranchRename::AlsoTheBranch && branch_named {
                return Some(BranchRenameRejection::EmptyName);
            }
        } else if !crate::git::is_valid_agent_name(name) {
            // A STANDALONE agent has no branch, but its name follows the same
            // rules as every other agent's, as it did when it was created.
            return Some(BranchRenameRejection::MalformedName);
        }
        // Block overlapping renames: a second concurrent `git branch -m` on the
        // same worktree would race the first (and could corrupt the in-flight
        // drift-suppression bookkeeping). Mirror the CreateAgent busy-guard.
        if self.is_in_flight(&InFlightKey::BranchRename(session_id.to_string())) {
            return Some(BranchRenameRejection::AlreadyInFlight);
        }
        None
    }

    /// Set (or, with `None`, clear) a session's custom title and persist it.
    /// A failed write is the caller's to answer: the memory already holds the
    /// new title, and only the caller knows what to put back.
    pub(crate) fn write_session_title(
        &mut self,
        session_id: &str,
        title: Option<String>,
    ) -> anyhow::Result<()> {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.title = title;
            session.updated_at = Utc::now();
        }
        if let Some(session) = self.sessions.iter().find(|s| s.id == session_id) {
            self.session_store.upsert_session(session)?;
        }
        Ok(())
    }

    /// Roll back the optimistic state that a rename call site set up before
    /// dispatching the branch-rename worker, for the rare case where the
    /// worker never started (a synchronous thread-spawn failure). Normally
    /// `BranchRenameCompleted` clears this state and reverts the title on both
    /// success and failure, but that event only fires if the worker actually
    /// ran, so on a spawn failure the caller must unwind here or the Busy
    /// hangs forever, `rename_expected` is orphaned, and the optimistic title
    /// is never reverted (permanently deferring drift detection). Removes the
    /// expected-branch stash, clears the in-flight marker, and restores
    /// `previous_title`. Idempotent.
    pub(crate) fn revert_optimistic_rename(
        &mut self,
        session_id: &str,
        previous_title: Option<String>,
    ) {
        self.rename_expected.remove(session_id);
        self.clear_in_flight(&InFlightKey::BranchRename(session_id.to_string()));
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.title = previous_title;
            session.updated_at = Utc::now();
            if let Err(err) = self.session_store.upsert_session(session) {
                crate::logger::error(&format!(
                    "failed to persist rename revert for {session_id}: {err}"
                ));
            }
        }
    }

    /// Refreshes the shared session snapshot used by the PR-sync background
    /// worker. Includes the latest known PR per session so the worker can use
    /// `gh pr view` for sessions that already have a persisted PR association.
    /// Rebuild the plan and give one immediate check to every agent that has
    /// just left the Inactive tail.
    ///
    /// The slow clock is the whole reason this is owed: an agent coming back
    /// from Inactive could otherwise sit for hours showing a pull-request badge
    /// that was last refreshed before it was put away, and reconnecting to it is
    /// exactly the moment its user starts reading that badge again.
    pub(crate) fn update_pr_sync_sessions(&mut self) {
        let returned = self.rebuild_pr_sync_plan();
        // Owed from a previous rebuild, whose check was refused. Retried once
        // each and then let go whatever happens, so this can never become a
        // queue nobody drains.
        for session_id in std::mem::take(&mut self.pr_return_checks_owed) {
            if self.sessions.iter().any(|s| s.id == session_id) {
                self.spawn_pr_check_for_session(&session_id, PR_CHECK_MIN_INTERVAL);
            }
        }
        for session_id in returned {
            // The ordinary deliberate-event debounce rather than none, so a
            // burst of status flips landing just after a batch's answers were
            // applied does not re-ask about every agent that batch stamped. It
            // is deliberately NOT a boot guard: the boot refresh is
            // asynchronous and has stamped nothing by the time the auto-reopen
            // sweep runs, so those returns all go through. A genuine return,
            // minutes or hours later, always gets its check.
            if !self.spawn_pr_check_for_session(&session_id, PR_CHECK_MIN_INTERVAL) {
                // Refused, commonly because GitHub was unavailable at the
                // moment the agent came back. Owe it one retry rather than
                // leaving the badge as stale as the slow clock left it.
                self.pr_return_checks_owed.insert(session_id);
            }
        }
    }

    /// The plan derivation itself. Returns the session ids that were in the
    /// Inactive tail last time and are not now, for the caller to re-check.
    fn rebuild_pr_sync_plan(&mut self) -> Vec<String> {
        let now_inactive: std::collections::HashSet<String> = self
            .sessions
            .iter()
            .filter(|s| crate::flat_list::is_inactive(s))
            .map(|s| s.id.clone())
            .collect();
        // Only ids that are still sessions: one that left the set by being
        // deleted has not come back to life.
        let returned: Vec<String> = self
            .pr_inactive_sessions
            .iter()
            .filter(|id| !now_inactive.contains(*id))
            .filter(|id| self.sessions.iter().any(|s| &&s.id == id))
            .cloned()
            .collect();
        self.pr_inactive_sessions = now_inactive;
        self.write_pr_sync_plan();
        returned
    }

    pub(crate) fn write_pr_sync_plan(&self) {
        let minted_renames: HashMap<String, String> = self
            .session_store
            .load_minted_branch_renames()
            .unwrap_or_default()
            .into_iter()
            .collect();
        let plan: Vec<PrSyncEntry> = self
            .sessions
            .iter()
            // A working copy that is gone is not polled: every question the
            // sync asks runs git in that directory.
            .filter(|s| !self.working_copy_missing(&s.id))
            .filter_map(|s| self.pr_sync_entry(s, minted_renames.get(&s.id).map(String::as_str)))
            .collect();
        *self
            .pr_sync_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = plan;
    }

    /// What the pull-request sync asks about `session`: the branch it is on
    /// now, every other branch its worktree has been on except the project's
    /// leading branch, and every pull request it has. `None` for a standalone
    /// agent, which has no branch to open a pull request from.
    /// `minted_rename` is the name an explicit rename gave the branch dux
    /// minted for it, if one did.
    fn pr_sync_entry(
        &self,
        session: &crate::model::AgentSession,
        minted_rename: Option<&str>,
    ) -> Option<PrSyncEntry> {
        let managed = session.workspace.as_managed()?;
        let history = self
            .branch_histories
            .get(&session.id)
            .map_or(&[][..], Vec::as_slice);
        let asks = self.pr_branch_asks.get(&session.id);
        let last_ask = |name: &str| asks.and_then(|asks| asks.get(name)).cloned();
        // The leading branch is where everybody's work lands, so its pull
        // requests are not this agent's. Unknown, nothing is excluded by name.
        let leading = self
            .projects
            .iter()
            .find(|p| p.id == managed.project_id)
            .and_then(|p| p.leading_branch.as_deref());
        let current_entry = history
            .iter()
            .find(|entry| entry.name == managed.branch_name);
        let current = crate::worker::PrSyncBranch {
            name: managed.branch_name.clone(),
            former_names: current_entry.map_or_else(Vec::new, |e| e.former_names.clone()),
            identity_at: session.branch_minted_at(minted_rename),
            tip: None,
            last_ask: last_ask(&managed.branch_name),
        };
        let history = history
            .iter()
            .filter(|entry| entry.name != managed.branch_name)
            .filter(|entry| leading != Some(entry.name.as_str()))
            .map(|entry| crate::worker::PrSyncBranch {
                name: entry.name.clone(),
                former_names: entry.former_names.clone(),
                identity_at: entry
                    .identity
                    .as_ref()
                    .and_then(|identity| chrono::DateTime::from_timestamp(identity.unix, 0)),
                tip: entry.tip.clone(),
                last_ask: last_ask(&entry.name),
            })
            .collect();
        Some(PrSyncEntry {
            session_id: session.id.clone(),
            worktree_path: managed.worktree_path.clone(),
            current,
            history,
            known: self.agent_prs.get(&session.id).cloned().unwrap_or_default(),
            agent_exited: !self.providers.contains_key(session.slot_tab_id()),
            inactive: crate::flat_list::is_inactive(session),
            history_per_cycle: usize::from(crate::config::effective_pr_history_branches_per_cycle(
                self.config.ui.pr_history_branches_per_cycle,
            )),
            settled_recheck: chrono::TimeDelta::seconds(i64::from(
                crate::config::effective_pr_settled_recheck_seconds(
                    self.config.ui.pr_settled_recheck_seconds,
                ),
            )),
        })
    }

    /// Apply a manual pull-request attachment: add the pull request to the
    /// agent's list as attached, mirror it in memory and re-derive the sync
    /// snapshot so the next cycle refreshes it. Attaching adds; the agent's
    /// other pull requests stay. Shared by the `AttachPullRequest` wire command
    /// and the `PullRequestResolved` attach handler, so both surfaces apply the
    /// exact same mutation. Returns the user-facing confirmation.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is one field of the pull request being attached, passed straight from the wire command and the resolver"
    )]
    pub(crate) fn apply_pr_attach(
        &mut self,
        session_id: &str,
        host: &str,
        owner_repo: &str,
        number: u64,
        title: &str,
        state: &str,
        url: &str,
    ) -> anyhow::Result<StatusText> {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            anyhow::bail!("unknown session: {session_id}");
        };
        // The stored state column is constrained to the three values
        // `reconstruct_pr_from_stored` understands; anything else would seed a
        // row the zero-network reconstruction silently drops.
        if !matches!(state, "OPEN" | "MERGED" | "CLOSED") {
            anyhow::bail!(
                "cannot attach PR #{number}: \"{state}\" is not a state dux can track \
                 (expected OPEN, MERGED or CLOSED)."
            );
        }
        let agent_name = session.display_label();
        // Store the host exactly as the sync planner would derive it (empty
        // means github.com, lowercased): a raw wire command can carry any
        // spelling, and an unnormalized stored row would never match the
        // planner's target, so it would never refresh.
        let host = crate::gh::normalized_github_host(host);
        let url = if url.trim().is_empty() {
            crate::gh::pull_request_url(&host, owner_repo, number)
        } else {
            url.to_string()
        };
        let stored = crate::storage::StoredPr {
            session_id: session_id.to_string(),
            pr_number: number,
            host,
            owner_repo: owner_repo.to_string(),
            state: state.to_string(),
            title: title.to_string(),
            url,
        };
        let Some(info) = crate::gh::reconstruct_pr_from_stored(&stored) else {
            anyhow::bail!("cannot attach PR #{number}: its state could not be read");
        };
        let key = crate::model::PrKey::new(info.host.clone(), info.owner_repo.clone(), number);
        let (mut rows, prefs) = self.pr_change_base(session_id)?;
        let earlier = rows.iter().find(|row| row.is(&key)).map(|row| {
            if row.attached {
                pull_requests::AttachedBefore::Attached
            } else {
                pull_requests::AttachedBefore::FoundOnly
            }
        });
        if let Some(row) = rows.iter_mut().find(|row| row.is(&key)) {
            row.refresh_from(&info);
            row.attached = true;
            // Attaching is asking to see it.
            row.hidden = false;
        } else {
            let mut row = crate::model::AgentPr::found(&info, chrono::Utc::now());
            row.found = false;
            row.attached = true;
            rows.push(row);
        }
        let message = pull_requests::attach_message(
            &agent_name,
            self.pr_own_repos.get(session_id),
            &rows,
            &key,
            earlier,
            prefs.sort_mode,
            self.finished_prs(),
        );
        self.commit_pr_change(session_id, &agent_name, rows, prefs)
            .map_err(|failure| anyhow::anyhow!(failure.to_string()))?;
        Ok(message)
    }
}

impl Engine {
    /// Dispatch the shared resolve→attach flow: validate synchronously, mint
    /// the ONE keyed op that spans resolve→attach, and spawn the lookup worker.
    /// Returns the op id and its pending (busy) status; the caller surfaces the
    /// busy (the TUI applies it as a reaction, the web returns it plus the op
    /// id in the `202` body). The final is resolved engine-side in
    /// `process_worker_event`'s `PullRequestResolved` attach arm, so neither
    /// surface can drift on the outcome handling.
    ///
    /// # Errors
    ///
    /// Returns the refusal when the GitHub integration or `gh` is unavailable,
    /// the session is unknown or standalone, an attach is already running for
    /// it, its project is gone, or the input is empty.
    pub fn dispatch_attach_pull_request(
        &mut self,
        session_id: &str,
        raw_input: &str,
    ) -> anyhow::Result<(String, StatusUpdate)> {
        // Same gate as the new-agent-from-PR flow: GitHub integration on AND an
        // authenticated `gh`.
        if !self.pr_agent_command_available() {
            anyhow::bail!(
                "Attaching a pull request requires GitHub integration and an authenticated \
                 gh CLI."
            );
        }
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            anyhow::bail!("unknown session: {session_id}");
        };
        let agent_name = session.display_label();
        // A standalone agent has no branch, so it has no pull request and
        // never can. Refused HERE, immediately after the existence check and
        // BEFORE the one-attach-at-a-time mutual block below, so the answer is
        // "this agent has no pull requests" rather than "wait for the attach
        // to finish" about a feature it does not have.
        let _ = self.branch_git_workspace(
            session_id,
            pull_requests::PR_FEATURE,
            STANDALONE_ADD_AS_PROJECT_REMEDY,
        )?;
        // One attach at a time per agent: a second one would resolve against
        // the same session and the arrival order would decide which pin wins.
        // After the existence check, so an unknown session still 404s. Only
        // `PrAttach` blocks here; a running `PrCheck` is background work and
        // must never stop the user attaching a pull request by hand.
        if self.is_in_flight(&InFlightKey::PrAttach(session_id.to_string())) {
            anyhow::bail!(pr_attach_in_flight_message(&agent_name));
        }
        let Some(project) = session
            .project_id()
            .and_then(|project_id| self.projects.iter().find(|p| p.id == project_id))
            .cloned()
        else {
            anyhow::bail!(
                "Cannot attach a pull request: agent \"{agent_name}\" belongs to a project \
                 dux no longer knows."
            );
        };
        if raw_input.trim().is_empty() {
            anyhow::bail!("Enter a GitHub PR URL, owner/repo#123, or a PR number.");
        }

        // Validation is done and the worker is about to be spawned, so the
        // agent's other pull-request operations are blocked from here until
        // the resolution arrives (the `BranchRename` ordering: mark once the
        // dispatch is certain, never before a refusal path).
        self.mark_in_flight(InFlightKey::PrAttach(session_id.to_string()));

        let op = status_op(crate::status_text![
            "Resolving PR to attach to agent ",
            q(agent_name),
            "..."
        ])
        .resolve_in_handler(pr_attach_final)
        .with_scope(self.current_origin.clone());
        let op_id = op.id().to_string();
        let pending = self.begin_status_op(&op);
        self.pending_pr_attach_ops.insert(op_id.clone(), op);

        let worker_tx = self.worker_tx.clone();
        let policy = self.github_host_policy();
        let raw = raw_input.to_string();
        let sid = session_id.to_string();
        let op_id_for_worker = op_id.clone();
        let unstarted = (session_id.to_string(), op_id.clone());
        let spawned = spawn_worker::spawn_engine_thread("dux-pr-attach", move || {
            use std::panic::AssertUnwindSafe;
            // Keep a sender outside `catch_unwind` so a panicking job still
            // resolves the keyed op instead of stranding its busy.
            let tx_panic = worker_tx.clone();
            let sid_panic = sid.clone();
            let op_id_panic = op_id_for_worker.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| {
                crate::gh::run_attach_pull_request_lookup_job(
                    project,
                    sid,
                    &raw,
                    &worker_tx,
                    Some(op_id_for_worker),
                    &policy,
                );
            })) {
                let reason = crate::engine::format_panic_payload(&*payload);
                crate::logger::error(&format!("pr-attach lookup worker panicked: {reason}"));
                let _ = tx_panic.send(crate::worker::WorkerEvent::PullRequestResolved {
                    result: Err(format!("Worker panicked: {reason}").into()),
                    purpose: crate::worker::PrLookupPurpose::Attach {
                        session_id: sid_panic,
                    },
                    status_op_id: Some(op_id_panic),
                });
            }
        });
        if let Err(err) = spawned {
            // The in-flight key and the op are already taken, so the attach
            // ends through the failure the worker would have sent, behind the
            // busy this returns.
            crate::logger::error(&format!(
                "Could not start the pr-attach lookup worker: {err}"
            ));
            let (session_id, op_id) = unstarted;
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::PullRequestResolved {
                    result: Err(format!("Could not start background worker: {err}").into()),
                    purpose: crate::worker::PrLookupPurpose::Attach { session_id },
                    status_op_id: Some(op_id),
                });
        }
        Ok((op_id, pending))
    }
}

impl Engine {
    /// The provider the project chose itself, or `None` when it follows the
    /// global default.
    pub fn project_explicit_default_provider(&self, project_id: &str) -> Option<ProviderKind> {
        self.projects
            .iter()
            .find(|project| project.id == project_id)
            .and_then(|project| project.explicit_default_provider.clone())
    }

    /// Whether the project chose its own default provider.
    pub fn project_uses_explicit_default_provider(&self, project_id: &str) -> bool {
        self.project_explicit_default_provider(project_id).is_some()
    }

    /// Whether the project's agents reopen at startup; a project with no choice
    /// of its own does.
    pub fn project_allows_auto_reopen(&self, project_id: &str) -> bool {
        self.projects
            .iter()
            .find(|project| project.id == project_id)
            .and_then(|project| project.auto_reopen_agents)
            .unwrap_or(true)
    }

    /// The name of the agent's project, or `unknown` when it has none dux
    /// knows.
    pub fn project_name_for_session(&self, session: &AgentSession) -> String {
        session
            .project_id()
            .and_then(|project_id| self.projects.iter().find(|p| p.id == project_id))
            .map_or_else(|| "unknown".to_string(), |p| p.name.clone())
    }

    /// Plan a standalone-agent create: validate the folder, resolve the title
    /// and the provider, and hand back the request to dispatch.
    ///
    /// THE ONE PLACE the standalone create's refusals live, so the web endpoint
    /// and the TUI's folder browser cannot answer the same question
    /// differently. Also returns the Busy message, because a keyed busy and its
    /// final have to name the same thing.
    ///
    /// # Errors
    ///
    /// Returns the refusal for a relative folder, a folder another agent already
    /// works in, an invalid agent name, or a provider that is not configured.
    pub fn plan_standalone_agent(
        &self,
        folder: &str,
        name: &str,
        provider: Option<&str>,
    ) -> anyhow::Result<(crate::worker::CreateAgentRequest, StatusText)> {
        let folder = PathBuf::from(folder.trim());
        if !folder.is_absolute() {
            anyhow::bail!(
                "A standalone agent needs an absolute path to the folder it should run in; \
                 \"{}\" is relative, and dux has no working directory to resolve it against \
                 on your behalf.",
                folder.display()
            );
        }
        // The occupied-directory refusal. Coding CLIs resume their conversation
        // history per directory, so a second agent in one directory would
        // silently pick up the first one's conversation.
        //
        // It compares against every agent, not only the standalone ones: a
        // managed agent's worktree is a directory just the same, and aiming a
        // standalone agent at one is worse than a shared conversation, because
        // the launch detaches the agent already there and the survivor then
        // blocks that worktree's deletion forever. Canonical paths, so a symlink
        // is not a way around it.
        //
        // This canonicalizes on the engine thread, which the folder probe's own
        // doc forbids for itself; the probe runs on a poll and would repeat that
        // cost forever, while this runs once per create. The blast radius is
        // wider than the folder just picked, because the loop canonicalizes
        // every existing agent's directory too, so one hung mount stalls the
        // engine actor for this whole call. That window is the accepted cost of
        // not splitting the create in two and re-checking afterwards anyway.
        //
        // The refusal is a signpost, not a wall: adding the folder as a project
        // is the multi-agent shape dux is built for.
        //
        // The standalone picker's project shortcuts ask this same function, so
        // a shortcut is greyed out exactly when this would refuse it.
        if let Some(existing) = crate::standalone_shortcuts::directory_occupant(
            &folder,
            self.sessions.iter().map(AgentSession::directory),
        )
        .and_then(|index| self.sessions.get(index))
        {
            anyhow::bail!(
                "Agent \"{}\" is already working in \"{}\". Coding CLIs resume their \
                 conversation history per directory, so a second agent there would silently \
                 pick up the first one's conversation. Add that folder as a project instead if \
                 you want several agents working on it: agents in a project each get their own \
                 worktree, so their conversations stay separate.",
                existing.display_label(),
                crate::home_path::shorten_home(&folder)
            );
        }
        // No branch is created here, but a standalone agent's name follows the
        // same rules as every other agent's, and this is the check the command
        // line cannot route around. An empty name is converted from the
        // folder's, which is valid by construction.
        let typed = name.trim();
        if !typed.is_empty() && !crate::git::is_valid_agent_name(typed) {
            anyhow::bail!("{}", crate::git::invalid_agent_name_refusal(typed));
        }
        let title = crate::git::standalone_agent_title(typed, &folder);
        // The GLOBAL default provider, the same source the config's own default
        // uses, unless the caller overrode it.
        let provider = self.standalone_provider(provider)?;
        let busy_message = crate::status_text![
            "Creating a standalone agent in ",
            q(crate::home_path::shorten_home(&folder)),
            "\u{2026}"
        ];
        Ok((
            crate::worker::CreateAgentRequest::Standalone {
                folder,
                title,
                provider,
            },
            busy_message,
        ))
    }

    /// The folder new standalone agents' folders are created in.
    pub fn standalone_agents_root(&self) -> PathBuf {
        crate::config::standalone_agents_root(&self.config, &self.paths)
    }

    /// The agent recorded at the folder a new standalone agent called `name`
    /// would get in `root`, which may be recorded there while it is missing.
    fn agent_recorded_at_new_folder(&self, root: &Path, name: &str) -> Option<&AgentSession> {
        let resolved = crate::agent_folders::folder_path_for(
            &crate::project_browser::canonical_or_original(root),
            name,
        );
        crate::standalone_shortcuts::directory_occupant(
            &resolved,
            self.sessions.iter().map(AgentSession::directory),
        )
        .and_then(|index| self.sessions.get(index))
    }

    /// What the name step needs to answer whether a create in a new folder
    /// would refuse `name`, off this thread.
    pub fn new_folder_lookup(&self, name: &str) -> crate::agent_job::NewFolderLookup {
        let root = self.standalone_agents_root();
        let name = name.trim();
        crate::agent_job::NewFolderLookup {
            recorded_agent: (!name.is_empty())
                .then(|| self.agent_recorded_at_new_folder(&root, name))
                .flatten()
                .map(AgentSession::display_label),
            name: name.to_string(),
            root,
            worktrees: self.worktree_ops().clone(),
        }
    }

    /// Plan a standalone-agent create in a new folder dux creates for it,
    /// named after the agent, in [`Self::standalone_agents_root`].
    ///
    /// The name is required, because it names the folder, and follows the
    /// agent-name rules every agent's does. Whether a folder of that name is
    /// already there is answered by the create itself, which refuses one
    /// atomically on its worker.
    ///
    /// # Errors
    ///
    /// Returns the refusal for an empty or invalid name, or a provider that is
    /// not configured.
    pub fn plan_standalone_agent_in_new_folder(
        &self,
        name: &str,
        provider: Option<&str>,
    ) -> anyhow::Result<(crate::worker::CreateAgentRequest, StatusText)> {
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!(
                "A standalone agent in a new folder needs a name, because the name is what dux \
                 calls the folder it creates. Give the agent a name and try again."
            );
        }
        if !crate::git::is_valid_agent_name(name) {
            anyhow::bail!("{}", crate::git::invalid_agent_name_refusal(name));
        }
        let provider = self.standalone_provider(provider)?;
        let root = self.standalone_agents_root();
        let folder = crate::agent_folders::folder_path_for(&root, name);
        if let Some(existing) = self.agent_recorded_at_new_folder(&root, name) {
            anyhow::bail!(
                "The standalone agent was not created at \"{}\". Agent \"{}\" already has that \
                 folder. Pick another name.",
                crate::home_path::shorten_home(&folder),
                existing.display_label()
            );
        }
        let busy_message = crate::status_text![
            "Creating the folder ",
            q(crate::home_path::shorten_home(&folder)),
            " and a standalone agent in it\u{2026}"
        ];
        Ok((
            crate::worker::CreateAgentRequest::StandaloneInNewFolder {
                root,
                title: name.to_string(),
                provider,
            },
            busy_message,
        ))
    }

    /// The provider a standalone create runs: `provider` when it names a
    /// configured one, the global default when it is absent.
    fn standalone_provider(&self, provider: Option<&str>) -> anyhow::Result<ProviderKind> {
        Ok(
            match provider.map(str::trim).filter(|value| !value.is_empty()) {
                Some(value) => {
                    if !self.config.providers.commands.contains_key(value) {
                        anyhow::bail!("{}", crate::provider::provider_not_configured(value));
                    }
                    crate::model::ProviderKind::new(value)
                }
                None => self.config.default_provider(),
            },
        )
    }

    /// The instant snapshot the standalone picker's project shortcuts are
    /// built from. The rows themselves read the filesystem, so they are built
    /// from this on a worker (`standalone_shortcuts::project_shortcuts`).
    pub fn standalone_shortcut_inputs(&self) -> crate::standalone_shortcuts::ShortcutInputs {
        crate::standalone_shortcuts::ShortcutInputs::snapshot(&self.projects, &self.sessions)
    }

    /// Resolve what git dux may do for one agent. `None` for an unknown id, so
    /// a route can still answer 404 for one.
    ///
    /// The companion to [`Self::branch_git_workspace`]: that one answers the
    /// branch-identity question with a refusal sentence, this one answers all
    /// three parts at once for a caller that has to choose between them (the
    /// changes routes, which work in a standalone agent's folder when it is a
    /// repository, and refuse when it is not).
    pub fn session_git_access(&self, session_id: &str) -> Option<SessionGitAccess> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let status = self.folder_repo_status(session_id);
        Some(match &session.workspace {
            crate::model::AgentWorkspace::Managed(managed) => {
                let worktree = PathBuf::from(&managed.worktree_path);
                match status {
                    crate::git::FolderRepoStatus::Missing => {
                        SessionGitAccess::WorkingCopyMissing { worktree }
                    }
                    // A stat dux could not get an answer to (an unreadable
                    // parent, a mount that is down) fails closed onto the same
                    // hedged sentence a standalone folder gets, rather than
                    // claiming the working copy was deleted.
                    crate::git::FolderRepoStatus::Indeterminate => SessionGitAccess::NoRepository {
                        quiet_reason: crate::working_copy::unreachable_working_copy_reason(
                            &worktree,
                        ),
                        directory: worktree,
                    },
                    _ => SessionGitAccess::Full { worktree },
                }
            }
            crate::model::AgentWorkspace::Folder(folder) => {
                let directory = PathBuf::from(&folder.folder_path);
                if status.changes_panel_works() {
                    SessionGitAccess::ChangesOnly { directory }
                } else {
                    SessionGitAccess::NoRepository {
                        quiet_reason: crate::working_copy::quiet_reason(
                            status,
                            &directory,
                            crate::model::AgentWorkspaceKind::Folder,
                        )
                        .unwrap_or_else(|| status.quiet_reason().to_string()),
                        directory,
                    }
                }
            }
        })
    }

    /// The chokepoint. Resolve a session id to the managed working copy a
    /// branch-identity git feature may run in, or an error saying why it may
    /// not.
    ///
    /// Every git action about the agent's branch goes through here: push, pull,
    /// fork, the pull-request routes, branch rename, provenance, the worktree
    /// manager. Hiding the buttons is not an answer, because each of those is
    /// also an HTTP route and a palette command, so a standalone agent's id
    /// could otherwise reach a real push in the user's folder.
    ///
    /// Deliberately not the question the changes panel asks, which is
    /// folder-driven and answered live by repository detection; see
    /// [`Self::folder_repo_status`].
    ///
    /// `feature` and `remedy` are the two halves of the refusal sentence; see
    /// [`standalone_agent_refusal`].
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session, and the refusal sentence for an
    /// agent with no managed working copy.
    pub fn branch_git_workspace(
        &self,
        session_id: &str,
        feature: &str,
        remedy: &str,
    ) -> anyhow::Result<&crate::model::ManagedWorkspace> {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id) else {
            anyhow::bail!("unknown session: {session_id}");
        };
        match session.workspace.as_managed() {
            Some(managed) => Ok(managed),
            None => anyhow::bail!(standalone_agent_refusal(
                &session.display_label(),
                feature,
                remedy
            )),
        }
    }

    /// The resolved environment an agent's processes run with. A managed agent
    /// gets the global environment merged with its project's; a standalone agent
    /// gets the global environment with no project overlay, like a standalone
    /// terminal, because there is no project to overlay it with. For the same
    /// reason a standalone agent runs no startup command.
    ///
    /// A named, tested answer rather than an inherited code path: a site that
    /// looked the project up and fell through `unwrap_or_default` would silently
    /// hand a project-less agent an empty environment, which is a very different
    /// thing from the global one.
    pub(crate) fn session_env(&self, session: &AgentSession) -> Vec<(String, String)> {
        let project_env = match self.session_env_overlay(session) {
            EnvOverlay::Project { env, .. } => env.clone(),
            EnvOverlay::GlobalOnly => std::collections::BTreeMap::new(),
        };
        // An environment that cannot be resolved never reaches a process: the
        // launch chokepoint refuses it (see `launch_env_refusal`) and every
        // terminal creator refuses it too.
        crate::config::resolve_agent_env(&self.config.env, &project_env).unwrap_or_default()
    }

    /// Whose variables an agent's processes run with: its project's overlaid on
    /// the global ones for a managed agent whose project is known, the global
    /// ones alone otherwise (a standalone agent, or a project record that is
    /// gone).
    pub(crate) fn session_env_overlay<'a>(&'a self, session: &AgentSession) -> EnvOverlay<'a> {
        let project = match &session.workspace {
            crate::model::AgentWorkspace::Managed(managed) => self
                .projects
                .iter()
                .find(|project| project.id == managed.project_id),
            crate::model::AgentWorkspace::Folder(_) => None,
        };
        match project {
            Some(project) => EnvOverlay::Project {
                name: &project.name,
                env: &project.env,
            },
            None => EnvOverlay::GlobalOnly,
        }
    }

    /// The refusal a launch of `session` gets when its environment cannot be
    /// resolved, or `None` when it can.
    pub(crate) fn launch_env_refusal(&self, session: &AgentSession) -> Option<String> {
        resolve_env_or_refuse(
            &self.config.env,
            self.session_env_overlay(session),
            &format!("start agent \"{}\"", session.display_label()),
        )
        .err()
        .map(|refusal| refusal.to_string())
    }

    /// Where an agent lives, as a phrase a status line can drop into a
    /// sentence: `project "web"` for a managed agent, `folder "~/notes"` for a
    /// standalone one. Folder paths are shortened against the server's home.
    pub(crate) fn session_location_phrase(&self, session: &AgentSession) -> StatusText {
        match &session.workspace {
            crate::model::AgentWorkspace::Managed(_) => {
                crate::status_text!["project ", q(self.project_name_for_session(session))]
            }
            crate::model::AgentWorkspace::Folder(folder) => crate::status_text![
                "folder ",
                q(crate::home_path::shorten_home(Path::new(
                    &folder.folder_path
                )))
            ],
        }
    }

    /// The status message shown when an existing agent's provider becomes ready
    /// after a reconnect. Shared by the TUI and the web so both report the SAME
    /// completion message (1:1) instead of a frontend echoing its own
    /// "attaching…" placeholder back to the user. `resume` is the result of
    /// [`should_resume_session`]. Callers may append extra context (e.g. a
    /// detached-worktree note) to the returned string.
    pub fn agent_reconnect_status_message(
        &self,
        session: &AgentSession,
        start: crate::model::ConversationStart,
    ) -> StatusText {
        let resolved = crate::config::resolve_provider(&self.config, &session.provider);
        self.agent_reconnect_status_message_for(session, &resolved.provider, start)
    }

    pub(crate) fn agent_reconnect_status_message_for(
        &self,
        session: &AgentSession,
        provider: &ProviderKind,
        start: crate::model::ConversationStart,
    ) -> StatusText {
        let location = self.session_location_phrase(session);
        if start.is_resume() {
            crate::status_text![
                "Resumed ",
                n(provider.as_str()),
                " agent ",
                q(session.display_label()),
                " in ",
                location,
                "."
            ]
        } else {
            crate::status_text![
                "Started fresh ",
                n(provider.as_str()),
                " session for agent ",
                q(session.display_label()),
                " in ",
                location,
                ". Your provider's own resume command can bring back an earlier conversation."
            ]
        }
    }

    /// Build the plan for reconnecting (relaunching) an agent session, the
    /// single source both surfaces call so the guards, the resume decision, and
    /// the status message are computed once. `force` is the force-reconnect
    /// (always-fresh) path. `pty_size` is the surface's launch size (the TUI's
    /// last known size; `(24, 80)` for the web).
    ///
    /// A returned `Launch` has ALREADY applied the pre-dispatch mutations (the
    /// force teardown via `clear_tab_runtime`, and detaching any agent holding
    /// the same worktree's live PTY); the caller only dispatches the request.
    /// The `AlreadyConnected`/`WorktreeMissing` variants apply no mutations.
    ///
    /// The resume decision uses `tab_resume_decision` (collision-aware) for both
    /// the request and the announced `resume`, so a surface never announces a
    /// resume that the dispatch downgrades to fresh.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session.
    pub fn reconnect_plan(
        &mut self,
        session_id: &str,
        mode: ReconnectMode,
        pty_size: (u16, u16),
    ) -> anyhow::Result<ReconnectPlan> {
        let force = mode == ReconnectMode::Force;
        let session = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown session: {session_id}"))?;

        // Check order mirrors the surfaces: normal reconnect refuses while a
        // provider is live; force skips that (it kills the provider). Both then
        // guard the worktree.
        if !force && self.providers.contains_key(session.slot_tab_id()) {
            return Ok(ReconnectPlan::AlreadyConnected {
                message: crate::status_text![
                    "Agent ",
                    q(session.display_label()),
                    " is already connected."
                ],
            });
        }
        // Both kinds have a directory to reconnect into, and both must
        // exist; only the sentence differs, because a standalone agent's
        // directory is the user's folder and dux cannot re-create it.
        if crate::git::directory_presence(std::path::Path::new(session.directory()))
            == crate::git::DirectoryPresence::Missing
        {
            return Ok(ReconnectPlan::WorktreeMissing {
                message: reconnect_directory_missing_message(&session),
            });
        }

        if force {
            // Kill the existing provider and clear ALL resume state (routed
            // through the single-source `clear_tab_runtime`, so the in-flight
            // `AgentLaunch` key goes too) so the relaunch is genuinely fresh.
            self.clear_tab_runtime(session.slot_tab_id());
        }
        // Detach any other session holding the same worktree's live PTY.
        let detached_label = self
            .detach_conflicting_worktree_session(session.directory(), &session.id)
            .map(|detached| detached.label);

        // The one resume decision: collision-aware, used for BOTH the request and
        // the announced message. Force never resumes.
        let resolved = crate::config::resolve_provider(&self.config, &session.provider);
        let resume = if force {
            crate::model::ConversationStart::Fresh
        } else {
            self.tab_resume_decision(
                &session,
                session.slot_tab_id(),
                &resolved.provider,
                crate::model::ConversationStart::Resume,
            )
        };
        let mut msg = self.agent_reconnect_status_message_for(&session, &resolved.provider, resume);
        if let Some(detached) = &detached_label {
            msg.push(crate::status_text![
                " Agent ",
                q(detached),
                " was detached to avoid worktree conflicts."
            ]);
        }
        // A standalone agent has no project whose default provider it could
        // be diverging from, so the note is simply not written for one.
        if let Some(note) = self.provider_divergence_note(&session) {
            msg.push(note);
        }

        let branch_name = session.display_label();
        let kind = if force {
            crate::worker::AgentLaunchKind::ForceReconnect {
                status_message: msg,
            }
        } else {
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: msg,
            }
        };
        // A resumed agent's pane clears, relaunches and streams the CLI's own
        // banner, so nothing is owed. A fresh one comes up empty and the
        // sentence is the only thing that says why.
        let request = self
            .build_agent_launch_request(session, resume, pty_size, kind)
            .quiet_status_on(if resume.is_resume() {
                crate::statusline::QuietSurfaces::BOTH
            } else {
                crate::statusline::QuietSurfaces::LOUD
            });
        let busy_message = if force {
            crate::status_text!["Starting fresh agent ", q(branch_name), "..."]
        } else {
            crate::status_text!["Launching agent ", q(branch_name), "..."]
        };
        Ok(ReconnectPlan::Launch {
            request: Box::new(request),
            busy_message,
            resume: resume.is_resume(),
            detached_label,
        })
    }

    /// The note a reconnect adds when the agent's effective provider is not its
    /// project's default, or `None` when they agree or the agent has no project.
    fn provider_divergence_note(&self, session: &AgentSession) -> Option<StatusText> {
        let project = session
            .project_id()
            .and_then(|project_id| self.projects.iter().find(|p| p.id == project_id))?;
        let effective = crate::config::resolve_provider(&self.config, &session.provider).provider;
        if project.default_provider == effective {
            return None;
        }
        let provider_label = if self.project_uses_explicit_default_provider(&project.id) {
            "current project provider"
        } else {
            "current global default provider"
        };
        Some(crate::status_text![
            " Note: this agent uses ",
            n(effective.as_str()),
            format!(". Your {} is ", provider_label),
            n(project.default_provider.as_str()),
            "."
        ])
    }

    /// Provider settings for a live or focused tab: a live tab's are the ones
    /// its process was started with, else `provider` resolves normally.
    pub fn tab_provider_config(
        &self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
    ) -> crate::config::ProviderCommandConfig {
        if let Some(pinned) = self.pinned_provider_configs.get(tab_id) {
            return pinned.config.clone();
        }
        crate::config::provider_config(&self.config, provider)
    }

    /// The provider a tab starts again with to continue what it runs: the one
    /// running, unless that provider has been removed, in which case the
    /// provider the tab's uses moved to (its own configured one).
    pub(crate) fn tab_relaunch_provider(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
    ) -> ProviderKind {
        if !self.tab_runs_a_removed_provider(tab_id) {
            return self.tab_running_provider(session, tab_id);
        }
        if self.is_slot_tab(session, tab_id) {
            return session.provider.clone();
        }
        self.agent_tabs
            .get(tab_id)
            .map_or_else(|| session.provider.clone(), |tab| tab.provider.clone())
    }

    /// Refuse `provider` unless it is configured, with the sentence every
    /// surface shows for it.
    pub(crate) fn require_configured_provider(
        &self,
        provider: &ProviderKind,
    ) -> anyhow::Result<()> {
        if !self
            .config
            .providers
            .commands
            .contains_key(provider.as_str())
        {
            anyhow::bail!(
                "{}",
                crate::provider::provider_not_configured(provider.as_str())
            );
        }
        Ok(())
    }

    /// Whether the process live in `tab_id` runs a provider that has since been
    /// removed: the name it runs under is no longer that provider's, even when
    /// a provider of that name exists again.
    pub(crate) fn tab_runs_a_removed_provider(&self, tab_id: &TabIdRef) -> bool {
        self.pinned_provider_configs
            .get(tab_id)
            .is_some_and(|pinned| pinned.retired)
    }

    /// Mark live tabs whose running provider was removed as retired, keeping
    /// the name they run under and the settings they started with (taken from
    /// `before` for a process with no launch record).
    pub fn pin_removed_provider_configs(
        &mut self,
        before: &Config,
        deleted: Option<&std::collections::HashSet<&str>>,
    ) {
        let live_ids: Vec<TabId> = self.providers.keys().cloned().collect();
        for tab_id in live_ids {
            let Some(running) = self.live_running_provider_for_tab(tab_id.as_ref_id()) else {
                continue;
            };
            let is_removed = match deleted {
                Some(set) => set.contains(running.as_str()),
                None => !self
                    .config
                    .providers
                    .commands
                    .contains_key(running.as_str()),
            };
            if is_removed {
                self.running_provider_pins
                    .entry(tab_id.clone())
                    .or_insert_with(|| running.clone());
                if let Some(pinned) = self.pinned_provider_configs.get_mut(&tab_id) {
                    pinned.retired = true;
                } else if let Some(cfg) = before.providers.commands.get(running.as_str()) {
                    self.pinned_provider_configs.insert(
                        tab_id,
                        PinnedProviderConfig {
                            config: cfg.clone(),
                            retired: true,
                        },
                    );
                }
            }
        }
    }

    fn live_running_provider_for_tab(&self, tab_id: &TabIdRef) -> Option<ProviderKind> {
        if let Some(pinned) = self.running_provider_pins.get(tab_id) {
            return Some(pinned.clone());
        }
        if let Some(session) = self.session_for_slot_tab(tab_id) {
            return Some(session.provider.clone());
        }
        self.agent_tabs.get(tab_id).map(|tab| tab.provider.clone())
    }

    /// Provider currently driving the session's live PTY, if any. After an
    /// in-place provider swap while the agent is still running, this returns
    /// the *original* provider until the user exits and relaunches, so the
    /// pane title doesn't lie about what's actually on screen.
    pub fn running_provider_for(&self, session: &AgentSession) -> ProviderKind {
        // The pin map is keyed by TAB id, so the agent's own pane reads the pin
        // under its session-slot tab, which the session's pointer names.
        self.running_provider_pins
            .get(session.slot_tab_id())
            .cloned()
            .unwrap_or_else(|| session.provider.clone())
    }

    /// Whether the agent's own provider may resume its prior conversation here.
    pub fn should_resume_session(&self, session: &AgentSession) -> bool {
        self.should_resume_provider(session, &session.provider)
    }

    /// The provider a new tab (added with no explicit provider arg) defaults to:
    /// the owning project's `default_provider`, falling back to the global config
    /// default only when the project is missing. The single-source rule both
    /// Rust surfaces call (the web `create_agent_tab`, the TUI new-tab flow) so
    /// the "+" quick-add and its picker's "default" marker cannot disagree with
    /// what launches. (The web TS mirror `defaultProviderForSession` reads the
    /// already-resolved `default_provider` off the spine's project.)
    /// `project_id` is `None` for a STANDALONE agent, which has no project to
    /// take a default from and so takes the global one, the same source the
    /// config's own default uses.
    pub fn default_provider_for_new_tab(&self, project_id: Option<&str>) -> ProviderKind {
        project_id
            .and_then(|project_id| self.projects.iter().find(|p| p.id == project_id))
            .map_or_else(
                || self.config.default_provider(),
                |p| p.default_provider.clone(),
            )
    }

    /// Whether a tab launching `session` with `provider` may resume that
    /// provider's prior conversation in the worktree: the provider must support
    /// resume and must have started here before. Resume history is per-provider
    /// (each CLI keeps its own conversation in the directory), so eligibility is
    /// judged against `provider`, not `session.provider`.
    pub(crate) fn should_resume_provider(
        &self,
        session: &AgentSession,
        provider: &ProviderKind,
    ) -> bool {
        let resolved = crate::config::resolve_provider(&self.config, provider);
        resolved.config.supports_session_resume()
            && session.has_started_provider(&resolved.provider)
    }

    /// The provider whose *live* conversation a tab currently owns, for
    /// resume-collision purposes. A retarget-while-running tab keeps owning its
    /// pinned (still-running) provider until it exits; otherwise it owns its
    /// configured provider: the session-slot tab's is `session.provider`, an
    /// extra tab's is its `agent_tabs` row provider.
    pub fn tab_running_provider(&self, session: &AgentSession, tab_id: &TabIdRef) -> ProviderKind {
        if let Some(pinned) = self.running_provider_pins.get(tab_id) {
            return pinned.clone();
        }
        if self.is_slot_tab(session, tab_id) {
            return session.provider.clone();
        }
        self.agent_tabs
            .get(tab_id)
            .map_or_else(|| session.provider.clone(), |t| t.provider.clone())
    }

    /// Effective provider for collision checks: live or pinned tabs keep what
    /// they run, while an unpinned in-flight launch resolves missing providers.
    fn tab_effective_live_provider(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
    ) -> ProviderKind {
        let running = self.tab_running_provider(session, tab_id);
        if self.running_provider_pins.contains_key(tab_id) || self.providers.contains_key(tab_id) {
            return running;
        }
        crate::config::resolve_provider(&self.config, &running).provider
    }

    /// The single source of truth for "does this tab launch resume?". Resume is
    /// per-provider: it holds only when the caller requested it, the effective
    /// `provider` is resume-eligible for this session, and no OTHER live or
    /// launching tab of the agent currently owns that same provider's
    /// conversation. A claude tab and an opencode tab of one agent can therefore
    /// both resume; only two tabs of the SAME provider collide. The
    /// single-threaded engine makes this atomic against concurrent launches: the
    /// in-flight `AgentLaunch` key is marked synchronously at dispatch, so two
    /// same-provider tabs can never both observe an empty slot and both resume.
    pub fn tab_resume_decision(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        requested: crate::model::ConversationStart,
    ) -> crate::model::ConversationStart {
        use crate::model::ConversationStart;
        if !requested.is_resume() {
            return ConversationStart::Fresh;
        }
        let resolved = crate::config::resolve_provider(&self.config, provider);
        if !resolved.config.supports_session_resume()
            || !session.has_started_provider(&resolved.provider)
        {
            return ConversationStart::Fresh;
        }
        let others_same_provider = self.tab_ids_for_session(&session.id).into_iter().any(|id| {
            id != tab_id
                && self.tab_is_live(id.as_ref_id())
                && !self.tab_runs_a_removed_provider(id.as_ref_id())
                && self.tab_effective_live_provider(session, &id) == resolved.provider
        });
        // A tab a working-copy recreate is about to start again is getting the
        // conversation back, though its old process is still shutting down.
        if !others_same_provider
            && !self.restart_will_resume(&session.id, tab_id, &resolved.provider)
        {
            ConversationStart::Resume
        } else {
            ConversationStart::Fresh
        }
    }

    /// The agent record for `session_id`, or `None`. A plain identity lookup by
    /// primary key, not a slot-ness question.
    pub fn session_by_id(&self, session_id: &str) -> Option<&AgentSession> {
        self.sessions.iter().find(|s| s.id == session_id)
    }

    /// Whether `tab_id` names `session`'s session-slot tab. The engine-side
    /// spelling of [`AgentSession::is_slot_tab`]; no call site compares a tab id
    /// against a session id inline.
    pub fn is_slot_tab(&self, session: &AgentSession, tab_id: &TabIdRef) -> bool {
        session.is_slot_tab(tab_id)
    }

    /// Slot-ness when only ids are in hand (the wire, REST and socket layers,
    /// which are handed two path segments and no records). An unknown
    /// `session_id` answers `false`: it names no agent, so it has no slot tab.
    ///
    /// That is deliberately NOT the fallback [`Self::slot_tab_id_of`] takes for
    /// the same unknown id. These two are asked for opposite purposes: this one
    /// guards refusal paths, where the safe answer to "is this the slot tab of an
    /// agent nobody has heard of" is no, while the other seeds enumerations,
    /// where dropping the key entirely would lose a runtime entry.
    pub fn is_slot_tab_of(&self, session_id: &SessionIdRef, tab_id: &TabIdRef) -> bool {
        self.session_by_id(session_id.as_str())
            .is_some_and(|session| session.is_slot_tab(tab_id))
    }

    /// The slot tab id for a session id, falling back to `session_id` itself when
    /// no such agent exists. The fallback keeps every enumeration seeded with a
    /// key rather than silently dropping one for a session that has already been
    /// removed from the map (the historical behavior of these paths).
    ///
    /// The asymmetry with [`Self::is_slot_tab_of`], which answers `false` for the
    /// same unknown id, is deliberate: a fallback preserves those enumeration
    /// seeds, while a `false` preserves the refusals that ask the question.
    pub fn slot_tab_id_of<'a>(&'a self, session_id: &'a SessionIdRef) -> &'a TabIdRef {
        self.session_by_id(session_id.as_str())
            // The fallback REINTERPRETS a session id as a tab id. Nothing
            // makes that a real tab any more, and it is not meant to be one: it
            // is a stable placeholder key for a session the map has already
            // forgotten, so an enumeration keeps its seed instead of silently
            // dropping an entry. Every live session answers from its pointer
            // above and never reaches here.
            .map_or(TabIdRef::new(session_id.as_str()), |session| {
                session.slot_tab_id()
            })
    }

    /// The agent whose session-slot tab is `tab_id`, or `None` when `tab_id` is
    /// an extra tab or names nothing. The inverse of
    /// [`AgentSession::slot_tab_id`], and the one place that resolves a bare tab
    /// id back to the agent it is the first tab of.
    pub fn session_for_slot_tab(&self, tab_id: &TabIdRef) -> Option<&AgentSession> {
        self.sessions.iter().find(|s| s.is_slot_tab(tab_id))
    }

    /// Every runtime-map key owned by a session: its session-slot tab plus every
    /// extra tab id. The single source of truth for teardown fan-out: a
    /// full-session teardown must clear all of these, not just the slot tab.
    ///
    /// The slot id comes from the session's stored pointer, and the extras from
    /// the in-memory map, which holds exactly the tabs that are not in the slot
    /// (see `SessionStore::load_extra_agent_tabs`).
    pub fn tab_ids_for_session(&self, session_id: &str) -> Vec<TabId> {
        let mut ids = vec![
            self.slot_tab_id_of(SessionIdRef::new(session_id))
                .to_owned(),
        ];
        ids.extend(
            self.agent_tabs
                .values()
                .filter(|t| t.session_id == session_id)
                .map(|t| TabId::new(t.id.clone())),
        );
        ids
    }

    /// Every tab id of a session in DISPLAY order: every tab by its position,
    /// the slot tab wherever the user left it. The extras are ordered by
    /// [`crate::model::tab_display_order`], the one comparator both surfaces'
    /// strips use, and the slot tab is placed among them by its own position.
    /// This method is the id form of that order, for the callers that hold no tab
    /// rows; [`Self::tab_ids_for_session`] is the unordered form, for fan-out
    /// over the whole set where order cannot matter.
    pub fn ordered_tab_ids_for_session(&self, session_id: &SessionIdRef) -> Vec<TabId> {
        let mut extras: Vec<&AgentTab> = self
            .agent_tabs
            .values()
            .filter(|t| t.session_id == session_id.as_str())
            .collect();
        extras.sort_by(|a, b| crate::model::tab_display_order(a, b));
        let slot_position = self
            .slot_tab_positions
            .get(session_id.as_str())
            .copied()
            .unwrap_or(0);
        let slot_index = crate::model::slot_tab_index(&extras, slot_position);
        let mut ids: Vec<TabId> = extras
            .into_iter()
            .map(|t| TabId::new(t.id.clone()))
            .collect();
        ids.insert(slot_index, self.slot_tab_id_of(session_id).to_owned());
        ids
    }

    /// Whether one tab is running or coming up: it holds a provider PTY, or an
    /// `AgentLaunch` for it is in flight. The one liveness predicate every
    /// tab-level question reads, so no two of them can disagree about whether a
    /// launching tab counts.
    pub fn tab_is_live(&self, tab_id: &TabIdRef) -> bool {
        self.providers.contains_key(tab_id)
            || self.is_in_flight(&InFlightKey::AgentLaunch(tab_id.to_owned()))
    }

    /// True if ANY tab of the session currently has a live provider PTY or an
    /// in-flight launch. Since no tab is privileged, this is what "the agent is
    /// still running" means: the session-slot row stays Active until its LAST
    /// tab is gone, and it drives resume liveness (whoever comes up alone
    /// resumes; everyone launched alongside a live/launching sibling is fresh).
    pub fn any_tab_active(&self, session_id: &str) -> bool {
        self.tab_ids_for_session(session_id)
            .into_iter()
            .any(|id| self.tab_is_live(id.as_ref_id()))
    }

    /// The first LIVE tab of a session, in display order (the same order the
    /// TUI's tab strip renders). A tab counts as live when it has a
    /// provider PTY or an in-flight `AgentLaunch`. Returns `None` when every
    /// tab is dormant, so callers know to fall back to the session-slot tab
    /// rather than land on a dormant tab that would relaunch on the next
    /// activation. Kept in core (not the TUI) because liveness is one predicate,
    /// [`Self::tab_is_live`], and every tab question asks it there.
    pub fn first_live_tab(&self, session_id: &str) -> Option<String> {
        self.ordered_tab_ids_for_session(SessionIdRef::new(session_id))
            .into_iter()
            .find(|id| self.tab_is_live(id.as_ref_id()))
            .map(TabId::into_string)
    }

    /// Resolve a tab id back to the session that owns it. An extra tab resolves
    /// via its `agent_tabs` row; otherwise the id is looked up as some agent's
    /// session-slot tab. Returns `None` for an unknown id.
    pub fn owning_session_for_tab(&self, tab_id: &str) -> Option<String> {
        // Transport-facing: the id arrives unclassified (a URL segment, a socket
        // frame). Named as a tab id here, at the door.
        let tab_id = TabIdRef::new(tab_id);
        if let Some(tab) = self.agent_tabs.get(tab_id) {
            return Some(tab.session_id.clone());
        }
        self.session_for_slot_tab(tab_id)
            .map(|session| session.id.clone())
    }

    /// The row of the agents list a pty belongs to, which is what a device
    /// drives: its agent's for a tab or a terminal an agent owns, its terminal
    /// row's for a project or standalone terminal, and its own for an id this
    /// engine does not know.
    pub fn pty_row(&self, pty_id: &str) -> crate::pty_owners::RowKey {
        let agent = self.owning_session_for_tab(pty_id).or_else(|| {
            self.companion_terminals
                .get(pty_id)
                .and_then(|terminal| match &terminal.owner {
                    crate::model::TerminalOwner::Session(session_id) => Some(session_id.clone()),
                    crate::model::TerminalOwner::Project(_)
                    | crate::model::TerminalOwner::Standalone => None,
                })
        });
        crate::pty_owners::RowKey::of(pty_id, agent.as_deref(), self.terminal_row_id(pty_id))
    }

    /// Swap which provider (CLI) an agent session uses on its NEXT launch.
    ///
    /// Does not kill or relaunch a running agent: it changes the persisted
    /// provider so the next launch uses it, and pins the previously-running
    /// provider while one is still on the session's PTY, so UI labels keep
    /// telling the truth until the user exits and relaunches.
    ///
    /// Returns the data each surface needs to format its own status message, so
    /// wording stays surface-side. An unknown session is an error; the caller
    /// owns the no-op "already uses this provider" case, since only the surface
    /// knows the session's display label for that copy.
    pub(crate) fn change_agent_provider(
        &mut self,
        session_id: &str,
        provider: &ProviderKind,
    ) -> anyhow::Result<ChangeAgentProviderOutcome> {
        self.require_configured_provider(provider)?;
        let index = self
            .sessions
            .iter()
            .position(|session| session.id == session_id)
            .ok_or_else(|| anyhow::anyhow!("unknown session: {session_id}"))?;

        let running = self
            .providers
            .contains_key(self.sessions[index].slot_tab_id());
        let previous = self.sessions[index].provider.clone();

        // The slot tab's row and the session's mirrored `provider` move
        // together, through the one write site that owns both.
        let updated_at = Utc::now();
        self.session_store
            .set_slot_provider(session_id, provider.as_str(), updated_at)?;
        let session = &mut self.sessions[index];
        session.provider = provider.clone();
        session.updated_at = updated_at;
        let updated = session.clone();

        // Pin the still-running provider so UI labels stay truthful until the
        // user exits and relaunches the agent. Only set on the first
        // swap-while-running: later swaps don't change what's spawned.
        if running {
            self.running_provider_pins
                .entry(updated.slot_tab_id().to_owned())
                .or_insert_with(|| previous.clone());
        }
        self.sync_missing_provider_warning();

        // The resume decision is asked of a TAB, compared against this session's
        // sibling tab ids: the tab being retargeted is the session-slot one.
        let resume_available = self.tab_resume_decision(
            &updated,
            updated.slot_tab_id(),
            provider,
            crate::model::ConversationStart::Resume,
        );

        Ok(ChangeAgentProviderOutcome {
            previous,
            running,
            resume_available: resume_available.is_resume(),
        })
    }

    /// The effective per-agent tab cap (clamped, default-substituted).
    pub fn agent_tabs_max(&self) -> u16 {
        crate::config::effective_agent_tabs_max(self.config.ui.agent_tabs_max)
    }

    /// Create a new extra tab for `session_id` running `provider`, persist its
    /// row, and dispatch a FRESH launch (extra tabs never resume). Returns the
    /// new tab id synchronously; the spawn itself is asynchronous, so a spawn
    /// failure lands in `process_agent_launch_failed`'s `Tab` arm, which removes
    /// this just-created row (it is `is_fresh`). The per-agent cap is enforced
    /// here, in one synchronous call (the single-threaded engine makes the
    /// check-then-insert atomic); it counts the session-slot tab.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session, an agent being deleted, a
    /// provider that is not configured, an agent already at its tab cap, a
    /// session database failure, or a launch that cannot be dispatched.
    pub fn create_tab(
        &mut self,
        session_id: &str,
        provider: ProviderKind,
        pty_size: (u16, u16),
    ) -> anyhow::Result<String> {
        let session = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown session: {session_id}"))?;

        // Refuse if this agent is mid-deletion: its worktree is about to be
        // removed, and spawning a fresh provider into it would race
        // `git::remove_worktree` (cwd-deleted-under-fork / git-lock).
        if self.closing_sessions.contains(session_id) {
            anyhow::bail!("this agent is being deleted; cannot start a new tab");
        }

        if !self
            .config
            .providers
            .commands
            .contains_key(provider.as_str())
        {
            anyhow::bail!(
                "{}",
                crate::provider::provider_not_configured(provider.as_str())
            );
        }

        // Per-agent cap. Every tab is a row, the slot tab included, so the
        // stored count is the whole count.
        let max_per_agent = i64::from(self.agent_tabs_max());
        if self.session_store.count_agent_tabs(session_id)? >= max_per_agent {
            anyhow::bail!("this agent already has the maximum of {max_per_agent} tabs");
        }

        let tab_id = uuid::Uuid::new_v4().to_string();
        let sort_order = self
            .session_store
            .max_tab_sort_order(session_id)?
            .unwrap_or(0)
            + 1;
        let tab = crate::model::AgentTab {
            id: tab_id.clone(),
            session_id: session_id.to_string(),
            provider: provider.clone(),
            sort_order,
            created_at: Utc::now(),
        };
        self.session_store.insert_agent_tab(&tab)?;
        self.agent_tabs.insert(TabId::new(tab_id.clone()), tab);

        let status_message = format!("Started a fresh {} tab.", provider.as_str());
        let request = self.build_tab_launch_request(
            TabId::new(tab_id.clone()),
            Some(provider),
            session,
            crate::model::ConversationStart::Fresh,
            pty_size,
            crate::worker::AgentLaunchKind::Tab {
                is_fresh: true,
                status_message: status_message.into(),
            },
        );
        // The launch itself runs on a worker (ready/failed arrives later), but the
        // dispatch is synchronous. If the worker thread fails to even start (e.g.
        // near an OS thread limit), no `WorkerEvent` is ever posted, so
        // `process_agent_launch_failed`'s `Tab` cleanup never runs, leaving this
        // just-inserted row a permanent ghost. Detect that synchronous failure and
        // clean up the fresh row here so the caller gets a real error instead.
        let reaction = self.apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        });
        let dispatch_failed = match &reaction {
            Ok(EventReaction::DispatchAgentLaunchView(view)) => !view.launched,
            Err(_) => true,
            Ok(_) => false,
        };
        if dispatch_failed {
            // Persist-first: only drop the in-memory entry once the row is
            // actually gone, so a failed DB delete leaves a visible/closeable tab
            // rather than an invisible ghost that still consumes a cap slot
            // (mirrors `close_tab` and `process_agent_launch_failed`'s Tab arm).
            match self.session_store.delete_agent_tab(&tab_id) {
                Ok(()) => {
                    self.agent_tabs.remove(TabIdRef::new(&tab_id));
                }
                Err(err) => crate::logger::error(&format!(
                    "failed to delete ghost extra tab {tab_id}: {err}",
                )),
            }
            let message = match reaction {
                Ok(EventReaction::DispatchAgentLaunchView(view)) => view.status.map_or_else(
                    || "the tab could not be launched".to_string(),
                    |s| s.message,
                ),
                Err(err) => err.to_string(),
                Ok(_) => "the tab could not be launched".to_string(),
            };
            anyhow::bail!("could not start tab: {message}");
        }

        Ok(tab_id)
    }

    /// Remove an extra tab's row (memory + session store) for a tab whose PTY
    /// is already gone, the clean-exit auto-close used by both surfaces' exit
    /// paths (see `clean_exit_closes_tab_row`). Returns `true` when a row was
    /// actually removed. A store failure is logged, not fatal: the in-memory
    /// removal already happened and the stale row is re-reconciled on the next
    /// restart at worst.
    pub(crate) fn remove_agent_tab_row(&mut self, tab_id: &str) -> bool {
        if self.agent_tabs.remove(TabIdRef::new(tab_id)).is_none() {
            return false;
        }
        self.sync_missing_provider_warning();
        // The row is gone, so nothing will ever read this tab's recorded verdict
        // again; keeping it would be one leaked entry per closed tab on a
        // long-running server.
        self.clear_tab_run_failure(TabIdRef::new(tab_id));
        if let Err(err) = self.session_store.delete_agent_tab(tab_id) {
            crate::logger::warn(&format!(
                "failed to delete cleanly-exited tab {tab_id} from the session store: {err}"
            ));
        }
        true
    }

    /// When one tab was created, in milliseconds since the epoch: the key
    /// duplicate provider labels are numbered by.
    pub fn tab_created_ms(&self, session: &AgentSession, tab_id: &TabIdRef) -> i64 {
        match self.agent_tabs.get(tab_id) {
            Some(tab) => tab.created_at.timestamp_millis(),
            None => self
                .slot_tab_created_ms
                .get(&session.id)
                .copied()
                .unwrap_or_else(|| session.created_at.timestamp_millis()),
        }
    }

    /// Every tab of a session in strip order, paired with the label the strip
    /// shows for it: the tab's EFFECTIVE provider (a retarget-while-running pin
    /// wins over the row, exactly as the pill reads it) run through
    /// [`crate::agent_tabs::tab_labels`], so a repeated provider carries the
    /// same disambiguating suffix the pills carry.
    ///
    /// Every sentence that names a tab reads it here. A confirmation, a status
    /// line and a pill that derive the name three different ways can disagree
    /// about which tab they mean, and the user has only the name to go on.
    pub(crate) fn tab_strip_labels(&self, session_id: &SessionIdRef) -> Vec<(TabId, String)> {
        let Some(session) = self.sessions.iter().find(|s| s.id == session_id.as_str()) else {
            return Vec::new();
        };
        let ids = self.ordered_tab_ids_for_session(session_id);
        let providers: Vec<String> = ids
            .iter()
            .map(|id| {
                self.tab_running_provider(session, id.as_ref_id())
                    .as_str()
                    .to_string()
            })
            .collect();
        let keyed: Vec<(&str, i64)> = ids
            .iter()
            .zip(&providers)
            .map(|(id, provider)| {
                (
                    provider.as_str(),
                    self.tab_created_ms(session, id.as_ref_id()),
                )
            })
            .collect();
        let labels = crate::agent_tabs::tab_labels(&keyed);
        ids.into_iter().zip(labels).collect()
    }

    /// One tab's name as prose names it: its strip label, upper-cased on the
    /// first character (see [`crate::agent_tabs::prose_tab_label`]). `None` for
    /// a tab this session does not have.
    ///
    /// Read it BEFORE a close when the sentence is about a close: the strip the
    /// user is looking at is the pre-close one, and that is the strip the
    /// confirmation and the status line must both be talking about.
    pub fn tab_prose_label(&self, session_id: &SessionIdRef, tab_id: &TabIdRef) -> Option<String> {
        self.tab_strip_labels(session_id)
            .into_iter()
            .find(|(id, _)| id.as_str() == tab_id.as_str())
            .map(|(_, label)| crate::agent_tabs::prose_tab_label(&label))
    }

    /// The tab that takes the slot when the tab currently in it is closed: the
    /// LEFTMOST other tab in the strip, so the successor is the one the user sees
    /// first. Live or dormant makes no difference; a tab is a tab.
    ///
    /// `None` when the agent has no other tab, which is the case that stays
    /// "closing the last tab detaches the agent".
    pub fn successor_slot_tab(&self, session_id: &SessionIdRef) -> Option<&AgentTab> {
        let slot = self.slot_tab_id_of(session_id);
        let successor = self
            .ordered_tab_ids_for_session(session_id)
            .into_iter()
            .find(|id| id.as_str() != slot.as_str())?;
        self.agent_tabs.get(successor.as_ref_id())
    }

    /// Hand the session slot to `session_id`'s leftmost other tab and
    /// return which tab took it, so the caller can tear the outgoing one down
    /// like any other tab.
    ///
    /// Nothing is re-keyed: the promoted tab keeps its id, its row, its PTY, its
    /// sockets, its attention flag and its resume state. Only its ROLE changes,
    /// which is why a promotion cannot strand a browser connection or a
    /// runtime-map entry.
    ///
    /// Persist-first, like every other tab mutation: the one transaction lands
    /// before memory moves, so a storage failure leaves the agent exactly as it
    /// was rather than pointing at a tab SQLite still calls an extra.
    fn promote_next_tab_into_slot(
        &mut self,
        session_id: &SessionIdRef,
        outgoing_tab_id: &TabIdRef,
    ) -> anyhow::Result<TabId> {
        let (new_slot, provider) = self
            .successor_slot_tab(session_id)
            .map(|t| (TabId::new(t.id.clone()), t.provider.clone()))
            .ok_or_else(|| anyhow::anyhow!(crate::agent_tabs::ONLY_TAB_CLOSE_REFUSAL))?;
        let updated_at = Utc::now();
        self.session_store.promote_tab_to_slot(
            session_id.as_str(),
            new_slot.as_str(),
            outgoing_tab_id.as_str(),
            provider.as_str(),
            updated_at,
        )?;
        // The in-memory `agent_tabs` map holds exactly the tabs that are NOT in
        // the slot, so the promoted one leaves it: listed in both places it
        // would be enumerated twice and counted twice. Its position moves to
        // the slot's own entry, where the strip order still finds it.
        if let Some(promoted) = self.agent_tabs.remove(&new_slot) {
            self.slot_tab_positions
                .insert(session_id.as_str().to_string(), promoted.sort_order);
            self.slot_tab_created_ms.insert(
                session_id.as_str().to_string(),
                promoted.created_at.timestamp_millis(),
            );
        }
        if let Some(session) = self
            .sessions
            .iter_mut()
            .find(|s| s.id == session_id.as_str())
        {
            session.slot_tab_id = new_slot.as_str().to_string();
            // The session's provider is a mirror of whichever tab holds the
            // slot, so it moves with the pointer (the storage half wrote the
            // same value in the same transaction).
            session.provider = provider;
            session.updated_at = updated_at;
            // The focus memory represents the slot tab as absence, so a memory
            // naming either end of this promotion is retired. Persisted in the
            // transaction above; this is the in-memory half of the same rule.
            let stale_memory = session
                .last_focused_tab
                .as_deref()
                .is_some_and(|id| id == new_slot.as_str() || id == outgoing_tab_id.as_str());
            if stale_memory {
                session.last_focused_tab = None;
            }
        }
        Ok(new_slot)
    }

    /// Make `tab_id` the agent's first tab: the one that starts and resumes
    /// the agent, whose provider is the agent's.
    ///
    /// Only the pointer moves, as in a promotion: every tab keeps its id, its
    /// place in the strip, its process and its sockets, and nothing restarts.
    /// The tab that held the pin becomes an extra tab running what it ran.
    ///
    /// Persist-first: the one transaction lands before memory moves, so a
    /// storage failure leaves the agent exactly as it was.
    ///
    /// # Errors
    ///
    /// Returns an error when the agent is being deleted, the tab is not one of
    /// the agent's, or the session database cannot store the move.
    pub fn make_tab_first(
        &mut self,
        session_id: &str,
        tab_id: &str,
    ) -> anyhow::Result<MakeTabFirstOutcome> {
        if self.closing_sessions.contains(session_id) || self.pending_deletions.contains(session_id)
        {
            anyhow::bail!(
                "This agent is being deleted, and its tabs go with it, so its first tab was not \
                 changed."
            );
        }
        let sid = SessionIdRef::new(session_id);
        if self.is_slot_tab_of(sid, TabIdRef::new(tab_id)) {
            return Ok(MakeTabFirstOutcome::AlreadyFirst);
        }
        let provider = match self.agent_tabs.get(TabIdRef::new(tab_id)) {
            Some(tab) if tab.session_id == session_id => tab.provider.clone(),
            _ => anyhow::bail!("{MAKE_FIRST_UNKNOWN_TAB}"),
        };
        let old_slot = self.slot_tab_id_of(sid).to_owned();
        // The memory spells the first tab as absence, so the tab the user is
        // on stays named: the old first tab gets its name, and the new one
        // becomes absence. Worked out from memory, which is ahead of any
        // focus switch still waiting to be saved.
        let last_focused_tab = match self
            .session_by_id(session_id)
            .and_then(|s| s.last_focused_tab.as_deref())
        {
            None => Some(old_slot.as_str().to_string()),
            Some(id) if id == tab_id => None,
            Some(other) => Some(other.to_string()),
        };
        let updated_at = Utc::now();
        let old_row = self.session_store.move_slot_to_tab(
            session_id,
            tab_id,
            old_slot.as_str(),
            provider.as_str(),
            last_focused_tab.as_deref(),
            updated_at,
        )
        .map_err(|err| {
            crate::logger::warn(&format!(
                "could not store {tab_id} as the first tab of agent {session_id}: {err:#}"
            ));
            anyhow::anyhow!(
                "The new first tab could not be saved, so the first tab did not move. Try again, \
                 and see dux.log if it keeps failing."
            )
        })?;
        // A focus switch still waiting to be saved lands after the move; this
        // save, queued behind it, puts the memory back.
        self.persist_last_focused_tab(session_id, last_focused_tab.clone());
        // The extras map holds exactly the tabs that are not in the slot, so
        // the two tabs trade places between it and the slot's own entries.
        if let Some(promoted) = self.agent_tabs.remove(TabIdRef::new(tab_id)) {
            self.slot_tab_positions
                .insert(session_id.to_string(), promoted.sort_order);
            self.slot_tab_created_ms.insert(
                session_id.to_string(),
                promoted.created_at.timestamp_millis(),
            );
        }
        self.agent_tabs.insert(old_slot.clone(), old_row);
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.slot_tab_id = tab_id.to_string();
            session.provider = provider;
            session.updated_at = updated_at;
            session.last_focused_tab = last_focused_tab;
        }
        self.sync_missing_provider_warning();
        Ok(MakeTabFirstOutcome::Moved)
    }

    /// Close one of an agent's tabs.
    ///
    /// Closing the tab in the session slot PROMOTES the leftmost other tab
    /// into it and then tears the outgoing tab down exactly like any other: the
    /// slot is a pointer, not an identity, so there is nothing special left to
    /// protect. Closing the LAST remaining tab is still refused, because an
    /// agent always has a slot; that close is the agent's detach, a different
    /// action.
    ///
    /// Either way the row goes first (a persistence failure leaves in-memory
    /// state untouched), then the PTY is torn down gracefully and every runtime
    /// map the tab keyed is cleared.
    ///
    /// # Errors
    ///
    /// Returns an error when the agent is being deleted (naming the delete when
    /// one is followed), the tab is the agent's last, does not belong to the
    /// session or is unknown, or the session database cannot delete its row.
    pub fn close_tab(&mut self, session_id: &str, tab_id: &str) -> anyhow::Result<CloseTabOutcome> {
        // Mid-deletion every tab is already being torn down with the worktree;
        // closing one on its own would race that teardown.
        if self.closing_sessions.contains(session_id) || self.pending_deletions.contains(session_id)
        {
            // A followed delete behind it is named, so its id can be followed.
            if let Some(in_the_way) = self
                .operations
                .holder_of(&InFlightKey::Agent(session_id.to_string()))
            {
                return Err(in_the_way.into());
            }
            anyhow::bail!("this agent is being deleted, and its tabs go with it");
        }
        // Transport-facing: two path segments arrive as bare strings, which is
        // exactly the pair a caller can swap unnoticed. Named here, at the door.
        //
        // Whose this tab is and which provider it runs, read BEFORE a promotion
        // moves the slot pointer and before the row goes: the terminating
        // entry carries it, so a delete or a relaunch moments later still finds
        // this process to wait for.
        let owner = self.terminating_owner_for_tab(session_id, TabIdRef::new(tab_id));
        let promoted = if self.is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(tab_id))
        {
            Some(
                self.promote_next_tab_into_slot(
                    SessionIdRef::new(session_id),
                    TabIdRef::new(tab_id),
                )?,
            )
        } else {
            match self.agent_tabs.get(TabIdRef::new(tab_id)) {
                Some(tab) if tab.session_id == session_id => {}
                Some(_) => anyhow::bail!("tab {tab_id} does not belong to session {session_id}"),
                None => anyhow::bail!("unknown tab: {tab_id}"),
            }

            // Persist first.
            self.session_store.delete_agent_tab(tab_id)?;
            None
        };
        // A tab a working-copy recreate waits to start again is closed, not
        // restarted. Only once the close is past its refusals: a refused close
        // leaves the tab, and its restart, where they were.
        self.stop_tab_restart(TabIdRef::new(tab_id));

        // Graceful PTY teardown (SIGTERM into the terminating set), then clear
        // every runtime map this tab keyed via the shared `clear_tab_runtime`
        // (begin_close_provider only drops `providers`, which clear_tab_runtime
        // then finds already gone, a harmless no-op).
        let label = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map_or_else(
                || tab_id.to_string(),
                super::model::AgentSession::display_label,
            );
        self.begin_close_provider(TabIdRef::new(tab_id), label, Some(owner));
        self.clear_tab_runtime(TabIdRef::new(tab_id));
        self.agent_tabs.remove(TabIdRef::new(tab_id));
        self.sync_missing_provider_warning();
        // Closing this tab may have removed the agent's last live process (its
        // session-slot tab already dormant). No tab is privileged, so recompute:
        // the agent detaches once nothing of it is live/launching. `any_tab_active`
        // is IN-FLIGHT-AWARE, so a sibling mid-launch keeps the agent attached
        // (the outcome both surfaces consume, instead of re-deriving it from
        // `has_live_process` (a `providers` lookup that misses in-flight launches).
        let detached = !self.any_tab_active(session_id);
        if detached {
            // Closing the tab in the SLOT is the deliberate "I am done with this
            // agent" gesture (the same one a clean exit of the slot tab is, which
            // clears the intent in `prune_exited_ptys`), so when it takes the
            // agent's last live process the auto-reopen intent goes with it
            // rather than resurrecting the agent at the next startup sweep. An
            // extra tab's close is not that gesture and leaves the intent alone.
            // The promotion transfers nothing else, but the intent belongs to the
            // gesture rather than to the tab, and leaving it set would reopen an
            // agent the user just closed.
            if promoted.is_some() {
                self.mark_session_desired_running(
                    session_id,
                    crate::model::DesiredRunning::Stopped,
                );
            }
            if self.mark_session_status(session_id, crate::model::SessionStatus::Detached) {
                self.update_pr_sync_sessions();
            }
        }
        Ok(CloseTabOutcome { detached, promoted })
    }

    /// Retarget a tab's provider (effective on its next launch). For the session-slot tab
    /// this delegates to the untouched
    /// [`Engine::change_agent_provider`]; for an extra tab it updates only that
    /// tab's row, pinning the previously-running provider if it is live.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session or tab, a provider that is not
    /// configured, or a session database write that fails.
    pub fn change_tab_provider(
        &mut self,
        session_id: &str,
        tab_id: &str,
        provider: &ProviderKind,
    ) -> anyhow::Result<ChangeAgentProviderOutcome> {
        // Transport-facing, exactly as in `close_tab`: name the two segments.
        if self.is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(tab_id)) {
            return self.change_agent_provider(session_id, provider);
        }
        let tab_id_ref = TabIdRef::new(tab_id);
        self.require_configured_provider(provider)?;

        let running = self.providers.contains_key(tab_id_ref);
        // Persist first: read the previous value read-only and verify ownership,
        // write the DB, and only mutate the in-memory row after the write
        // succeeds, so a persistence failure leaves memory and SQLite in sync
        // (mirroring `create_tab`/`close_tab`).
        let previous = self
            .agent_tabs
            .get(tab_id_ref)
            .filter(|t| t.session_id == session_id)
            .map(|t| t.provider.clone())
            .ok_or_else(|| anyhow::anyhow!("unknown tab: {tab_id}"))?;
        self.session_store
            .update_agent_tab_provider(tab_id, provider.as_str())?;
        if let Some(tab) = self.agent_tabs.get_mut(tab_id_ref) {
            tab.provider = provider.clone();
        }

        if running {
            self.running_provider_pins
                .entry(tab_id_ref.to_owned())
                .or_insert_with(|| previous.clone());
        }
        self.sync_missing_provider_warning();

        // Resume eligibility for an extra tab retarget follows the same rule
        // as an actual launch: the newly-selected provider must be
        // resume-eligible for this session AND no other live/launching tab of
        // the session currently owns that provider's conversation. Compute it
        // with `tab_resume_decision` (requested=true) rather than hardcoding
        // false, so a retarget to a previously-started, not-live-elsewhere
        // provider correctly reports that it will resume on next launch.
        let resume_available = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|session| {
                self.tab_resume_decision(
                    session,
                    tab_id_ref,
                    provider,
                    crate::model::ConversationStart::Resume,
                )
                .is_resume()
            });

        Ok(ChangeAgentProviderOutcome {
            previous,
            running,
            resume_available,
        })
    }

    /// Remember (or clear) the tab the user last focused on `session_id`.
    /// Normalizes `tab_id` to `None` when it is absent, equal to `session_id`
    /// (the session-slot tab, represented as absence), or does not name a live
    /// extra tab belonging to this session, so a stale/foreign id can never be
    /// persisted. The choice is in force in memory at once and saved on a
    /// worker, in the order the switches happened; a save that fails is
    /// logged rather than reported, since nothing the user sees depends on it
    /// until the next start.
    ///
    /// # Errors
    ///
    /// Returns an error for an unknown session.
    pub fn set_last_focused_tab(
        &mut self,
        session_id: &str,
        tab_id: Option<&str>,
    ) -> anyhow::Result<()> {
        if !self.sessions.iter().any(|s| s.id == session_id) {
            anyhow::bail!("unknown session: {session_id}");
        }
        // The slot tab is represented as absence. That question goes to the
        // resolver, never to an inline `id != session_id`: the slot is a stored
        // pointer, so it is not answerable by comparing against the session id.
        let normalized = match tab_id {
            Some(id)
                if !self.is_slot_tab_of(SessionIdRef::new(session_id), TabIdRef::new(id))
                    && self
                        .agent_tabs
                        .get(TabIdRef::new(id))
                        .is_some_and(|t| t.session_id == session_id) =>
            {
                Some(id.to_string())
            }
            _ => None,
        };
        self.persist_last_focused_tab(session_id, normalized.clone());
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            session.last_focused_tab = normalized;
        }
        Ok(())
    }

    /// Save a session's remembered tab on a worker: a tab switch is a key
    /// press, and the database can be held by another writer for seconds.
    /// The writes go through one lane in the order the switches happened, so
    /// the last switch is the one the database keeps; a write that fails is
    /// logged, since the in-memory choice is already in force.
    fn persist_last_focused_tab(&self, session_id: &str, tab_id: Option<String>) {
        let db_path = self.paths.sessions_db_path.clone();
        let ticket = crate::changes_lane::ticket(&focused_tab_lane(&db_path));
        let session_id = session_id.to_string();
        let spawned = std::thread::Builder::new()
            .name("dux-focused-tab".into())
            .spawn(move || {
                let _turn = ticket.wait();
                // Written only while the tab is still an extra one: a promotion
                // that made it the slot tab since must not be undone.
                let saved = crate::storage::SessionStore::open_live(&db_path).and_then(|store| {
                    store.remember_focused_extra_tab(&session_id, tab_id.as_deref())
                });
                if let Err(err) = saved {
                    crate::logger::warn(&format!(
                        "could not remember the focused tab of agent {session_id}: {err:#}"
                    ));
                }
            });
        if let Err(err) = spawned {
            crate::logger::warn(&format!(
                "could not start the worker that remembers a focused tab: {err}"
            ));
        }
    }

    /// Wait until every focused-tab write asked for so far has finished.
    #[cfg(any(test, feature = "test-support"))]
    pub fn wait_for_focused_tab_writes(&self) {
        drop(crate::changes_lane::ticket(&focused_tab_lane(&self.paths.sessions_db_path)).wait());
    }

    /// Give the focused-tab writes still queued up to `bound` to finish, for
    /// a process about to exit; answers whether they did. One left behind is
    /// a remembered tab lost, which is logged.
    pub fn flush_focused_tab_writes(&self, bound: Duration) -> bool {
        let flushed = crate::changes_lane::ticket(&focused_tab_lane(&self.paths.sessions_db_path))
            .wait_at_most(bound)
            .is_some();
        if !flushed {
            crate::logger::warn(
                "a remembered focused tab was still being saved at exit and may be lost",
            );
        }
        flushed
    }
}

/// The outcome of [`Engine::reconnect_plan`]: everything a surface needs to
/// relaunch (or refuse to relaunch) an agent. Core computes the resume decision
/// and status once for both the TUI and web surfaces.
///
/// A `Launch` plan has already applied the pre-dispatch mutations (force teardown
/// and any conflicting-worktree detach); the caller only dispatches `request`.
pub enum ReconnectPlan {
    /// Normal reconnect refused: a provider is already live. The caller shows
    /// `message` and does nothing else.
    AlreadyConnected {
        /// The sentence to show.
        message: StatusText,
    },
    /// The session's worktree is gone. The caller surfaces `message` as an error
    /// (the TUI as a status error, the web as a 400).
    WorktreeMissing {
        /// The error to show.
        message: StatusText,
    },
    /// Relaunch: dispatch `request` and surface `busy_message` as the pending
    /// status. `resume` is the collision-aware decision the request carries, so a
    /// surface can announce it truthfully. `detached_label` names any conflicting
    /// same-worktree agent that was detached to make room (already applied).
    Launch {
        /// The launch to dispatch.
        request: Box<crate::worker::AgentLaunchRequest>,
        /// The busy shown while it runs.
        busy_message: StatusText,
        /// Whether the launch resumes the provider's conversation.
        resume: bool,
        /// The agent detached to make room, if any.
        detached_label: Option<String>,
    },
}

impl std::fmt::Debug for ReconnectPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ReconnectPlan::AlreadyConnected { message } => f
                .debug_struct("AlreadyConnected")
                .field("message", message)
                .finish(),
            ReconnectPlan::WorktreeMissing { message } => f
                .debug_struct("WorktreeMissing")
                .field("message", message)
                .finish(),
            ReconnectPlan::Launch {
                busy_message,
                resume,
                detached_label,
                ..
            } => f
                .debug_struct("Launch")
                .field("busy_message", busy_message)
                .field("resume", resume)
                .field("detached_label", detached_label)
                .finish_non_exhaustive(),
        }
    }
}

/// Why [`Engine::make_tab_first`] refuses a tab that is not one of the agent's.
pub const MAKE_FIRST_UNKNOWN_TAB: &str = "That tab is not one of this agent's tabs, so the first \
     tab did not move. Choose one of the agent's own tabs and try again.";

/// Result of [`Engine::make_tab_first`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MakeTabFirstOutcome {
    /// The pin moved to the tab.
    Moved,
    /// The tab already was the agent's first tab, so nothing changed.
    AlreadyFirst,
}

/// Result of [`Engine::close_tab`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseTabOutcome {
    /// Whether closing the tab DETACHED the agent (it was the agent's last live
    /// tab). Computed with the in-flight-aware `any_tab_active`, so both
    /// surfaces consume this authoritative value instead of re-deriving
    /// detachment from a `providers`-only liveness check that misses a
    /// sibling's in-flight launch.
    pub detached: bool,
    /// The tab that took the session slot, when the closed tab was the one in
    /// it. `None` for an ordinary extra tab's close. Surfaces use it to say
    /// which tab is the agent's first pill now, and to land the user on it.
    pub promoted: Option<TabId>,
}

/// Result of [`Engine::change_agent_provider`]: the data a surface needs to
/// craft its own user-facing status message after a successful swap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeAgentProviderOutcome {
    /// The provider the session used before the swap.
    pub previous: ProviderKind,
    /// Whether a provider was still running on the session's PTY at swap time.
    /// When true, the swap takes effect only after the user exits and relaunches.
    pub running: bool,
    /// Whether the newly-selected provider can resume a prior conversation on
    /// this worktree (it supports resume and has been launched here before).
    pub resume_available: bool,
}

/// Whose environment variables a process is started with: the global ones
/// alone, or the global ones overlaid with a project's.
#[derive(Clone, Copy, Debug)]
pub enum EnvOverlay<'a> {
    /// `[env]` in config.toml and nothing else.
    GlobalOnly,
    /// `[env]` overlaid with the named project's variables.
    Project {
        /// The project's name, for the refusal.
        name: &'a str,
        /// The project's variables.
        env: &'a std::collections::BTreeMap<String, String>,
    },
}

/// A start dux refused because its environment could not be resolved. Its
/// text is a whole sentence, so a surface shows it as it is rather than behind
/// a prefix of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvRefusal(String);

impl std::fmt::Display for EnvRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EnvRefusal {}

/// Why one variable cannot be passed on, or `None` when it can. Never names
/// the value.
fn env_variable_fault(name: &str, value: &str) -> Option<&'static str> {
    if !crate::config::is_valid_env_name(name) {
        return Some("its name is not a valid variable name");
    }
    match crate::config::expand_env_vars(value) {
        None => Some("its value has invalid expansion syntax"),
        Some(expanded) if expanded.contains('\0') => Some("its value contains a NUL byte"),
        Some(_) => None,
    }
}

/// The environment a process dux starts runs with, or a refusal rather than a
/// start with no variables: the environment `overlay` resolves to, or an [`EnvRefusal`]
/// saying that dux did not `act`, which variable could not be resolved, why,
/// and where to fix it. A value is never named, and neither is a name that is
/// not a variable name, which may be a token pasted where a name goes. The
/// refusal is also written to dux.log.
///
/// # Errors
///
/// Returns the [`EnvRefusal`] when a variable cannot be resolved.
pub fn resolve_env_or_refuse(
    global_env: &std::collections::BTreeMap<String, String>,
    overlay: EnvOverlay<'_>,
    act: &str,
) -> anyhow::Result<Vec<(String, String)>> {
    let empty = std::collections::BTreeMap::new();
    let project_env = match overlay {
        EnvOverlay::GlobalOnly => &empty,
        EnvOverlay::Project { env, .. } => env,
    };
    let err = match crate::config::resolve_agent_env(global_env, project_env) {
        Ok(env) => return Ok(env),
        Err(err) => err,
    };
    let mut merged = global_env.clone();
    merged.extend(project_env.clone());
    let culprit = merged
        .iter()
        .find_map(|(name, value)| env_variable_fault(name, value).map(|why| (name, why)));
    let project_place =
        |project: &str| format!("the environment variables of project \"{project}\"");
    let (what, where_it_is) = match culprit {
        Some((name, why)) => {
            let place = match overlay {
                EnvOverlay::Project { name: project, .. } if project_env.contains_key(name) => {
                    project_place(project)
                }
                EnvOverlay::Project { .. } | EnvOverlay::GlobalOnly => {
                    "[env] in config.toml".to_string()
                }
            };
            let what = if crate::config::is_valid_env_name(name) {
                format!("environment variable {name} could not be resolved, because {why}")
            } else {
                format!("an environment variable could not be resolved, because {why}")
            };
            (what, place)
        }
        // Every variable passes on its own, so name both places it can be
        // fixed and give the resolver's own reason.
        None => (
            format!("the environment variables could not be resolved ({err:#})"),
            match overlay {
                EnvOverlay::Project { name: project, .. } => {
                    format!("[env] in config.toml or {}", project_place(project))
                }
                EnvOverlay::GlobalOnly => "[env] in config.toml".to_string(),
            },
        ),
    };
    let refusal =
        format!("dux did not {act}: {what}. Fix or remove it in {where_it_is}, then try again.");
    crate::logger::warn(&refusal);
    Err(anyhow::Error::new(EnvRefusal(refusal)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_support::{
        sample_project, sample_session, sample_standalone_session, test_engine,
    };

    /// Both surfaces print this confirmation word for word (the browser's copy
    /// lives in `lib/checkoutDefaultBranch.ts` and is pinned to the same text).
    #[test]
    fn the_checkout_default_confirmation_names_the_project_and_its_current_base() {
        assert_eq!(
            checkout_default_branch_confirm_body("dux", Some("develop")),
            "This switches the source checkout for \"dux\" back to its default branch, \
             moving HEAD in the shared repository. New worktrees branch from \"develop\" now. \
             After the checkout, they branch from the default branch."
        );
        assert_eq!(
            checkout_default_branch_confirm_body("dux", None),
            "This switches the source checkout for \"dux\" back to its default branch, \
             moving HEAD in the shared repository. After the checkout, new worktrees branch \
             from the default branch."
        );
    }

    /// An engine with one managed agent that has one extra tab, for the
    /// slot-tab resolvers.
    fn engine_with_an_extra_tab() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(crate::engine::test_support::sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "b1"));
        engine.agent_tabs.insert(
            TabId::new("tab-b"),
            crate::model::AgentTab {
                id: "tab-b".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: Utc::now(),
            },
        );
        (engine, tmp)
    }

    #[test]
    fn slot_tab_resolvers_agree_on_which_tab_is_the_slot() {
        let (engine, _tmp) = engine_with_an_extra_tab();
        let session = engine.session_by_id("s1").expect("session").clone();

        let slot = session.slot_tab_id().to_owned();
        assert_eq!(
            engine.slot_tab_id_of(SessionIdRef::new("s1")),
            slot.as_ref_id()
        );
        assert!(engine.is_slot_tab(&session, &slot));
        assert!(engine.is_slot_tab_of(SessionIdRef::new("s1"), &slot));

        // The extra tab is not the slot tab, whichever way it is asked.
        assert!(!engine.is_slot_tab(&session, TabIdRef::new("tab-b")));
        assert!(!engine.is_slot_tab_of(SessionIdRef::new("s1"), TabIdRef::new("tab-b")));
    }

    #[test]
    fn session_for_slot_tab_is_the_inverse_and_ignores_extra_tabs() {
        let (engine, _tmp) = engine_with_an_extra_tab();
        let slot = engine.slot_tab_id_of(SessionIdRef::new("s1")).to_owned();

        assert_eq!(
            engine.session_for_slot_tab(&slot).map(|s| s.id.as_str()),
            Some("s1")
        );
        // An extra tab is somebody's tab but nobody's SLOT tab.
        assert!(
            engine
                .session_for_slot_tab(TabIdRef::new("tab-b"))
                .is_none()
        );
        assert!(engine.session_for_slot_tab(TabIdRef::new("nope")).is_none());
    }

    #[test]
    fn slot_ness_of_an_unknown_session_is_false_and_its_slot_id_falls_back() {
        let (engine, _tmp) = engine_with_an_extra_tab();

        // No agent, so nothing can be its slot tab.
        assert!(!engine.is_slot_tab_of(SessionIdRef::new("ghost"), TabIdRef::new("ghost")));
        assert!(!engine.is_slot_tab_of(SessionIdRef::new("ghost"), TabIdRef::new("tab-b")));
        // But the fallback still yields a key, so enumerating a removed session
        // produces one rather than dropping it.
        assert_eq!(
            engine.slot_tab_id_of(SessionIdRef::new("ghost")).as_str(),
            "ghost"
        );
        assert_eq!(
            engine.tab_ids_for_session("ghost"),
            vec![TabId::new("ghost")]
        );
    }

    #[test]
    fn tab_ids_for_session_leads_with_the_slot_tab() {
        let (engine, _tmp) = engine_with_an_extra_tab();
        assert_eq!(
            engine.tab_ids_for_session("s1"),
            vec![
                engine.slot_tab_id_of(SessionIdRef::new("s1")).to_owned(),
                TabId::new("tab-b")
            ]
        );
    }

    /// The display ordering: slot tab first, then extras by `sort_order`, with
    /// `created_at` and then the id breaking the ties.
    #[test]
    fn ordered_tab_ids_for_session_sorts_by_sort_order_then_created_at_then_id() {
        let (mut engine, _tmp) = engine_with_an_extra_tab();
        let early = Utc::now();
        let late = early + chrono::Duration::seconds(5);
        let mut add = |id: &str, sort_order: i64, created_at: chrono::DateTime<Utc>| {
            engine.agent_tabs.insert(
                TabId::new(id),
                crate::model::AgentTab {
                    id: id.to_string(),
                    session_id: "s1".to_string(),
                    provider: ProviderKind::new("codex"),
                    sort_order,
                    created_at,
                },
            );
        };
        // Two tabs tie on `sort_order`: the older one comes first.
        add("tab-late", 0, late);
        add("tab-early", 0, early);
        // Two tabs tie on both, so only the id can separate them.
        add("tab-z", 2, early);
        add("tab-a", 2, early);

        assert_eq!(
            engine.ordered_tab_ids_for_session(SessionIdRef::new("s1")),
            vec![
                engine.slot_tab_id_of(SessionIdRef::new("s1")).to_owned(),
                TabId::new("tab-early"),
                TabId::new("tab-late"),
                // `tab-b` from the fixture, at sort_order 1.
                TabId::new("tab-b"),
                TabId::new("tab-a"),
                TabId::new("tab-z"),
            ]
        );
    }

    /// An engine with one ordinary managed agent and one standalone agent, for
    /// the background-enumerator gates. Every enumerator must enrol the first
    /// and skip the second: a plain folder has no branch to watch and no
    /// repository to ask GitHub about, and enrolling it would burn a git or
    /// `gh` call per cycle to produce an error nobody can act on.
    fn engine_with_a_standalone_agent()
    -> (Engine, crate::test_scratch::ScratchDir, tempfile::TempDir) {
        let (mut engine, tmp) = test_engine();
        let folder = tempfile::tempdir().expect("folder");
        engine
            .projects
            .push(crate::engine::test_support::sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "b1"));
        engine.sessions.push(sample_standalone_session(
            "sa1",
            folder.path().to_string_lossy().as_ref(),
        ));
        (engine, tmp, folder)
    }

    /// A managed working copy that is gone is its OWN verdict, never a git
    /// error: there is no directory to run git in, so the panel goes quiet and
    /// says what happened and what it takes to get the agent running again.
    #[test]
    fn session_git_access_reports_a_missing_working_copy_rather_than_a_git_error() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);

        let access = engine.session_git_access("s1").expect("a known agent");
        assert!(
            matches!(access, SessionGitAccess::WorkingCopyMissing { .. }),
            "got {access:?}"
        );
        assert!(!access.changes_panel_works());
        assert!(!access.mutations_allowed());
        assert!(access.working_copy_missing());
        let reason = access.quiet_reason().expect("a missing copy is quiet");
        assert!(reason.contains("/tmp/s1-worktree"), "{reason}");
        assert!(!reason.to_lowercase().contains("busy"), "{reason}");
        assert!(reason.contains("recreated"), "{reason}");
        assert!(engine.working_copy_missing("s1"));
    }

    /// The same fact about a standalone agent's own folder points at the user
    /// rather than at a button: dux never creates, moves or removes it.
    #[test]
    fn a_missing_standalone_folder_keeps_the_folder_wording() {
        let (mut engine, _tmp, folder) = engine_with_a_standalone_agent();
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::Missing);

        match engine.session_git_access("sa1") {
            Some(SessionGitAccess::NoRepository { quiet_reason, .. }) => {
                assert!(
                    quiet_reason.contains(&folder.path().to_string_lossy().to_string()),
                    "{quiet_reason}"
                );
                assert!(
                    quiet_reason.contains("Restore the folder"),
                    "{quiet_reason}"
                );
                assert!(
                    !quiet_reason.to_lowercase().contains("busy"),
                    "{quiet_reason}"
                );
            }
            other => panic!("a missing folder stays folder-shaped, got {other:?}"),
        }
        assert!(
            !engine.working_copy_missing("sa1"),
            "a standalone folder is never a dux-managed working copy"
        );
    }

    /// An unprobed managed agent answers exactly as it always did, so nothing
    /// is refused for the moment between a restart and the probe landing.
    #[test]
    fn an_unprobed_managed_agent_still_has_the_full_git_surface() {
        let (engine, _tmp, _folder) = engine_with_a_standalone_agent();
        assert!(!engine.working_copy_missing("s1"));
        assert!(matches!(
            engine.session_git_access("s1"),
            Some(SessionGitAccess::Full { .. })
        ));
    }

    /// The changed-files watch declines a working copy that is gone, so the
    /// poller never runs git there and never reports a busy repository.
    #[test]
    fn the_changed_files_watch_declines_a_missing_working_copy() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        assert!(
            engine.set_watched_session(Some("s1")).is_some(),
            "precondition: a present working copy is watched"
        );
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);

        assert!(
            engine.set_watched_session(Some("s1")).is_none(),
            "a directory that is gone is not polled"
        );
        assert_eq!(
            engine.watched_session_id.as_deref(),
            Some("s1"),
            "the panel still shows this agent, it just has nothing to poll"
        );
    }

    /// A poller that hits a directory that is gone is how dux learns about an
    /// agent nobody is watching: the verdict is otherwise refreshed only at
    /// startup, at creation and when the agent is on screen, so branch sync and
    /// pull-request sync kept running git in a deleted directory every cycle.
    #[test]
    fn a_pollers_own_failure_downgrades_the_verdict_and_takes_the_agent_out() {
        let (mut engine, tmp, _folder) = engine_with_a_standalone_agent();
        engine.update_branch_sync_sessions();
        assert_eq!(
            engine.branch_sync_sessions.lock().expect("lock").len(),
            1,
            "precondition: enrolled while the copy is there"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let gone = tmp.path().join("never-existed");
        report_missing_directory(&tx, "s1", &gone);
        let event = rx.try_recv().expect("the poller reports the directory");
        let _ = engine.process_worker_event(event);

        assert_eq!(
            engine.folder_repo_status("s1"),
            crate::git::FolderRepoStatus::Missing
        );
        assert!(
            engine.branch_sync_sessions.lock().expect("lock").is_empty(),
            "and the next cycle has nothing to run git in"
        );
    }

    /// A thread that panicked holding the branch-sync plan leaves a plan that
    /// is still whole, so it keeps being rebuilt rather than freezing.
    #[test]
    fn a_poisoned_branch_sync_plan_is_still_rebuilt() {
        let (engine, _tmp, _folder) = engine_with_a_standalone_agent();
        let plan = Arc::clone(&engine.branch_sync_sessions);
        let _ = std::thread::spawn(move || {
            let _guard = plan.lock().expect("lock");
            panic!("poison the plan");
        })
        .join();

        engine.update_branch_sync_sessions();

        assert_eq!(
            engine
                .branch_sync_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1
        );
    }

    /// A stat that failed for any other reason is not a report: wiping an
    /// agent's git surface because its mount blipped is the loss this guard
    /// exists for.
    #[test]
    fn a_poller_reports_nothing_about_a_directory_it_could_not_stat() {
        use std::os::unix::fs::PermissionsExt;
        let holder = tempfile::tempdir().expect("holder");
        let locked = holder.path().join("locked");
        std::fs::create_dir_all(locked.join("inner")).expect("inner");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");

        let (tx, rx) = std::sync::mpsc::channel();
        report_missing_directory(&tx, "s1", &locked.join("inner"));
        let answered = rx.try_recv().is_ok();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlock");

        assert!(!answered, "an unreachable directory is not a deleted one");
    }

    /// Every background enumerator treats a missing working copy the way it
    /// treats a plain folder: skipped, with no error per cycle.
    #[test]
    fn the_background_enumerators_skip_a_missing_working_copy() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.update_branch_sync_sessions();
        assert_eq!(
            engine.branch_sync_sessions.lock().expect("lock").len(),
            1,
            "precondition: the managed agent is enrolled while its copy is there"
        );

        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);
        engine.update_branch_sync_sessions();
        assert!(
            engine.branch_sync_sessions.lock().expect("lock").is_empty(),
            "branch sync skips a working copy that is gone"
        );
        assert!(
            !engine.spawn_pr_check_for_session("s1", Duration::from_secs(0)),
            "the pull-request one-shot skips it too"
        );
    }

    /// The three-way capability, resolved in one engine round trip so a route
    /// cannot ask half the question. A managed agent gets everything; a
    /// standalone agent in a repository gets the changes panel and nothing
    /// branch-shaped; a standalone agent in a plain folder gets neither, with
    /// a sentence saying why.
    #[test]
    fn session_git_access_answers_the_three_way_capability() {
        let (mut engine, _tmp, folder) = engine_with_a_standalone_agent();

        match engine.session_git_access("s1") {
            Some(SessionGitAccess::Full { worktree }) => {
                assert_eq!(worktree, std::path::Path::new("/tmp/s1-worktree"));
            }
            other => panic!("a managed agent has the full git surface, got {other:?}"),
        }

        // Not probed yet: honest-quiet, and no mutations on a guess. The
        // sentence is a wait rather than an accusation, because this is the
        // state a healthy repository passes through on the way to its verdict.
        match engine.session_git_access("sa1") {
            Some(SessionGitAccess::NoRepository { quiet_reason, .. }) => {
                assert!(quiet_reason.contains("still looking"), "{quiet_reason}");
            }
            other => panic!("an unprobed folder must be honest-quiet, got {other:?}"),
        }

        // The folder IS a repository: the changes panel works, and only that.
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::WorkingRepo);
        match engine.session_git_access("sa1") {
            Some(SessionGitAccess::ChangesOnly { directory }) => {
                assert_eq!(directory, folder.path());
            }
            other => panic!("a repository folder gets the changes panel, got {other:?}"),
        }

        // A folder inside somebody else's repository stays quiet, and says so
        // in its own words rather than reporting a busy repository.
        engine.folder_repo_statuses.insert(
            "sa1".to_string(),
            crate::git::FolderRepoStatus::InsideRepoRootedElsewhere,
        );
        match engine.session_git_access("sa1") {
            Some(SessionGitAccess::NoRepository { quiet_reason, .. }) => {
                assert!(quiet_reason.contains("rooted elsewhere"), "{quiet_reason}");
                assert!(!quiet_reason.to_lowercase().contains("busy"));
            }
            other => panic!("a nested folder must stay quiet, got {other:?}"),
        }

        assert!(engine.session_git_access("nope").is_none());
    }

    /// A provider the client made up is refused, rather than being spawned as a
    /// command.
    ///
    /// This is the only create path that takes a provider from the request, and
    /// an unconfigured name falls back to being used AS THE COMMAND, so without
    /// the check an HTTP body could name any executable on the server's PATH.
    #[test]
    fn a_standalone_create_refuses_a_provider_that_is_not_configured() {
        let (engine, tmp) = test_engine();
        let folder = tmp.path().join("plain");
        std::fs::create_dir_all(&folder).expect("folder");
        let folder = folder.to_string_lossy().to_string();

        let err = engine
            .plan_standalone_agent(&folder, "", Some("not-a-provider"))
            .expect_err("an unconfigured provider is refused");
        assert!(
            err.to_string().contains("not configured"),
            "and says so in the user's terms, got: {err}"
        );

        // A configured one still plans, so the guard is about the value and not
        // about overrides in general.
        let configured = engine
            .config
            .providers
            .commands
            .keys()
            .next()
            .expect("the default config configures providers")
            .clone();
        engine
            .plan_standalone_agent(&folder, "", Some(&configured))
            .expect("a configured provider is accepted");
    }

    /// "Nobody has looked yet" reads as a wait, not as a fault on the user's
    /// machine: a freshly created agent in a healthy repository spends a moment
    /// in this state, and it must not be told to check that git is installed.
    #[test]
    fn an_unprobed_folder_is_not_reported_as_a_broken_git() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_standalone_session("sa1", "/home/someone/notes"));

        let status = engine.folder_repo_status("sa1");
        assert_eq!(status, crate::git::FolderRepoStatus::Unprobed);
        // Gates exactly as Indeterminate does: fail closed on both.
        assert!(!status.mutations_allowed());
        assert!(!status.changes_panel_works());
        assert!(!status.git_can_see_path());
        let reason = status.quiet_reason();
        assert!(
            reason.contains("still looking"),
            "it reads as a wait, got: {reason}"
        );
        assert!(
            !reason.contains("git is installed"),
            "and never accuses the user's machine, got: {reason}"
        );
    }

    /// One probe per standalone agent at a time.
    ///
    /// Every question about the folder asks for a refresh, and the web's
    /// changed-files poller asks every two seconds for as long as the panel is
    /// open, so without the in-flight key this was an unbounded loop of OS
    /// threads each running up to four git subprocesses, in exactly the case
    /// where the feature works (a folder that IS a repository).
    #[test]
    fn a_second_folder_repo_probe_is_a_no_op_while_the_first_is_in_flight() {
        let (mut engine, tmp) = test_engine();
        let folder = tmp.path().join("plain-folder");
        std::fs::create_dir_all(&folder).expect("folder");
        let folder = folder.to_string_lossy().to_string();
        engine
            .sessions
            .push(sample_standalone_session("sa1", &folder));

        // Three asks in a row, as the poller would make them.
        engine.spawn_folder_repo_probe("sa1");
        engine.spawn_folder_repo_probe("sa1");
        engine.spawn_folder_repo_probe("sa1");

        let first = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the first ask really does probe");
        assert!(matches!(
            &first,
            WorkerEvent::FolderRepoStatusReady { session_id, .. } if session_id == "sa1"
        ));
        assert_eq!(
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(200))
                .err()
                .map(|_| ()),
            Some(()),
            "the asks that arrived while a probe was in flight spawned nothing"
        );

        // The answer being applied is what re-arms the next probe: the key is
        // cleared by the handler, not by a timer.
        engine.process_worker_event(first);
        engine.spawn_folder_repo_probe("sa1");
        assert!(
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok(),
            "a later ask probes again once the previous answer landed"
        );
    }

    /// A probe whose THREAD never started must give the in-flight key back.
    ///
    /// `spawn_loop_worker` does not clear keys on a spawn failure, and the
    /// `FolderRepoStatusReady` handler never runs for a thread that never
    /// started, so a key not given back would stay pinned for the rest of the
    /// run: the folder would answer `Unprobed` forever, its changes panel stay
    /// quiet, its mutations be refused, and nothing short of a restart heal it.
    #[test]
    fn a_folder_repo_probe_that_cannot_spawn_re_arms_the_next_ask() {
        let (mut engine, tmp) = test_engine();
        let folder = tmp.path().join("plain-folder");
        std::fs::create_dir_all(&folder).expect("folder");
        let folder = folder.to_string_lossy().to_string();
        engine
            .sessions
            .push(sample_standalone_session("sa1", &folder));

        engine
            .force_loop_worker_spawn_failure
            .store(true, std::sync::atomic::Ordering::SeqCst);
        engine.spawn_folder_repo_probe("sa1");
        assert!(
            !engine.is_in_flight(&InFlightKey::FolderRepoProbe("sa1".to_string())),
            "a probe that never started must not keep holding its slot"
        );

        // A worker that never started is a feature that is off, so it says so
        // on the lane both surfaces drain rather than only in the log.
        let posted = engine.worker_rx.try_recv().expect("a spawn-failure status");
        let WorkerEvent::PollerStatus(status) = posted else {
            panic!("a failed spawn reports on the poller-status lane");
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Warning);
        assert!(status.message.contains("this agent's git status"));
        assert!(
            status
                .message
                .contains("The next look at this agent asks again"),
            "the probe really does retry, so the sentence must not send the user \
             for a restart: {}",
            status.message
        );

        // And the next ask really does probe, without a restart or an event
        // that can no longer arrive.
        engine.spawn_folder_repo_probe("sa1");
        assert!(
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .is_ok(),
            "the ask after a failed spawn classifies the folder"
        );
    }

    /// The stored verdict goes with the session, so a deleted agent leaves no
    /// residue in the map.
    #[test]
    fn deleting_an_agent_drops_its_folder_repo_verdict() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_standalone_session("sa1", "/home/someone/notes");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::NoRepo);

        engine
            .finish_delete_session("sa1")
            .expect("delete the session");
        assert!(
            !engine.folder_repo_statuses.contains_key("sa1"),
            "the verdict is runtime state keyed by session id and goes with it"
        );
    }

    #[test]
    fn managed_working_copies_lists_only_managed_agents_and_records_transitions() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine
            .sessions
            .push(sample_standalone_session("sa1", "/tmp/plain-sa1"));

        let listed = engine.managed_working_copies(&[
            "s1".to_string(),
            "sa1".to_string(),
            "missing".to_string(),
        ]);
        assert_eq!(
            listed,
            vec![(
                "s1".to_string(),
                PathBuf::from("/tmp/s1-worktree"),
                crate::git::FolderRepoStatus::WorkingRepo,
            )]
        );

        assert!(
            !engine.record_managed_worktree_status("sa1", crate::git::FolderRepoStatus::Missing)
        );
        assert!(
            !engine
                .record_managed_worktree_status("missing", crate::git::FolderRepoStatus::Missing)
        );
        assert!(!engine.folder_repo_statuses.contains_key("sa1"));
        assert!(!engine.folder_repo_statuses.contains_key("missing"));

        assert!(
            !engine.record_managed_worktree_status("s1", crate::git::FolderRepoStatus::WorkingRepo),
            "repeating the effective verdict is not a transition"
        );
        assert!(
            engine.record_managed_worktree_status("s1", crate::git::FolderRepoStatus::Missing),
            "moving to Missing is a transition"
        );
        assert!(engine.working_copy_missing("s1"));
        assert!(
            !engine.record_managed_worktree_status("s1", crate::git::FolderRepoStatus::Missing),
            "staying Missing is not a second transition"
        );
        assert!(
            engine.record_managed_worktree_status("s1", crate::git::FolderRepoStatus::WorkingRepo),
            "recovering to WorkingRepo is a transition"
        );
        assert!(!engine.working_copy_missing("s1"));
    }

    /// A standalone agent renames no branch, but its name follows the same
    /// rules as every other agent's. Clearing it lands on the folder's name
    /// converted into a valid agent name, the one creation would have given it,
    /// so a cleared name never shows something the field could not accept.
    #[test]
    fn renaming_a_standalone_agent_is_held_to_the_agent_naming_rules() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_standalone_session("sa1", "/home/someone/My Notes"));

        assert_eq!(
            engine.prepare_branch_rename(
                "sa1",
                "My Notes (2026)",
                crate::engine::BranchRename::NameOnly
            ),
            BranchRenamePlan::Rejected(BranchRenameRejection::MalformedName)
        );
        assert_eq!(
            engine.sessions[0].title.as_deref(),
            Some("sa1-title"),
            "nothing was written"
        );

        let plan = engine.prepare_branch_rename(
            "sa1",
            "My-Notes-2026",
            crate::engine::BranchRename::AlsoTheBranch,
        );
        assert!(
            matches!(&plan, BranchRenamePlan::TitleWritten { name, sync_branches: false } if name == "My-Notes-2026"),
            "a standalone rename writes the title and syncs no branch, got {plan:?}"
        );
        assert_eq!(engine.sessions[0].title.as_deref(), Some("My-Notes-2026"));

        // With no branch to rename, the branch flag is no reason to refuse
        // clearing it.
        assert_eq!(
            engine.prepare_branch_rename("sa1", "   ", crate::engine::BranchRename::AlsoTheBranch),
            BranchRenamePlan::TitleCleared
        );
        assert_eq!(engine.sessions[0].title, None);
        assert_eq!(engine.sessions[0].display_label(), "My-Notes");
    }

    /// A MANAGED agent keeps the refname rules, because its name really does
    /// become a git branch.
    #[test]
    fn renaming_a_managed_agent_still_enforces_the_refname_rules() {
        let (mut engine, _tmp) = test_engine();
        engine
            .projects
            .push(crate::engine::test_support::sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        assert!(matches!(
            engine.prepare_branch_rename(
                "s1",
                "My Notes",
                crate::engine::BranchRename::AlsoTheBranch
            ),
            BranchRenamePlan::Rejected(BranchRenameRejection::MalformedName)
        ));
    }

    /// Every pull-request route refuses a standalone id with a purposeful
    /// message rather than an accidental error, and refuses it BEFORE the
    /// one-attach-at-a-time mutual block: the ordering is existence, then
    /// workspace, then in-flight, so a standalone agent is never told to "wait
    /// for the attach to finish" about a feature it does not have.
    #[test]
    fn every_pull_request_route_refuses_a_standalone_agent_before_the_in_flight_check() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        // Arm the mutual block that the workspace gate must beat.
        engine.mark_in_flight(InFlightKey::PrAttach("sa1".to_string()));

        let key = crate::model::PrKey::new("github.com", "o/r", 1);
        let detach = engine.detach_pull_request("sa1", &key).unwrap_err();
        let hide = engine.hide_pull_request("sa1", &key).unwrap_err();
        let show = engine.show_pull_request("sa1", &key).unwrap_err();
        let sort = engine
            .set_pull_request_sort("sa1", crate::pr_list::PrSortMode::Manual)
            .unwrap_err();
        let moved = engine
            .move_pull_request("sa1", &key, crate::pr_list::MoveTo::Top)
            .unwrap_err();
        let reorder = engine
            .reorder_pull_requests("sa1", std::slice::from_ref(&key))
            .unwrap_err();
        let branches = engine.pull_request_branches("sa1").unwrap_err();
        let attach = engine
            .dispatch_attach_pull_request("sa1", "https://github.com/o/r/pull/1")
            .unwrap_err();

        for (what, err) in [
            ("detach", detach),
            ("hide", hide),
            ("show", show),
            ("sort", sort),
            ("move", moved),
            ("reorder", reorder),
            ("branches", branches),
            ("attach", attach),
        ] {
            let message = err.to_string();
            assert!(
                message.contains("standalone agent"),
                "{what} must say what this agent is, got {message:?}"
            );
            assert!(
                message.contains("no branch"),
                "{what} must say why there is no pull request, got {message:?}"
            );
            assert!(
                !message.contains("still resolving"),
                "{what} must refuse on the workspace before the in-flight block, got {message:?}"
            );
        }
    }

    /// The same gate for an id that names no agent at all: existence still
    /// wins, so an unknown id keeps its unknown-session error (the surfaces'
    /// 404) rather than being told it is standalone.
    #[test]
    fn an_unknown_id_still_gets_the_unknown_session_error() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        let err = engine
            .detach_pull_request("nope", &crate::model::PrKey::new("github.com", "o/r", 1))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown session"), "got {err:?}");
    }

    #[test]
    fn the_branch_watcher_never_enrols_a_standalone_agent() {
        let (engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.update_branch_sync_sessions();
        let enrolled: Vec<String> = engine
            .branch_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.session_id.clone())
            .collect();
        assert_eq!(
            enrolled,
            vec!["s1".to_string()],
            "a folder has no branch to watch"
        );
    }

    #[test]
    fn the_pull_request_watcher_never_enrols_a_standalone_agent() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.update_pr_sync_sessions();
        let enrolled: Vec<String> = engine
            .pr_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.session_id.clone())
            .collect();
        assert_eq!(
            enrolled,
            vec!["s1".to_string()],
            "a folder has no branch to open a pull request from"
        );
    }

    /// A created agent joins the pull-request plan the moment its row is
    /// written, rather than whenever something unrelated next rebuilds it: an
    /// agent can push, open and merge its pull request well inside the time an
    /// idle workspace goes without a rebuild.
    #[test]
    fn a_created_agent_joins_the_pull_request_plan_at_once() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.update_pr_sync_sessions();
        let worktree = tempfile::tempdir().expect("worktree");
        let session = sample_session("s2", "p1", "feat/new");
        let client =
            crate::pty::PtyClient::spawn_with_env("cat", &[], worktree.path(), 24, 80, 100, &[])
                .unwrap();
        let _ = engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
            spawn_ticket: None,
            request: crate::worker::AgentLaunchRequest {
                tab_id: session.slot_tab_id().to_owned(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: crate::config::ProviderCommandConfig::default(),
                env: Vec::new(),
                identity: crate::term_identity::TerminalIdentity::default(),
                resume: false,
                pty_size: (24, 80),
                scrollback_lines: 100,
                kind: crate::worker::AgentLaunchKind::Create {
                    birth_identity: None,
                    status_message: StatusText::default(),
                    status_warns: false,
                    status_notes: None,
                    pull_request_pin: None,
                    repo_path: "/tmp/p1".into(),
                    owns_worktree: true,
                    startup_result: None,
                    status_op_id: "op-create".into(),
                },
                wants_fullscreen: false,
                status_quiet: crate::statusline::QuietSurfaces::LOUD,
            },
            client,
        });

        let mut enrolled: Vec<String> = engine
            .pr_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.session_id.clone())
            .collect();
        enrolled.sort();
        assert_eq!(enrolled, vec!["s1".to_string(), "s2".to_string()]);
        assert!(
            engine.pr_last_checked.contains_key("s2"),
            "a branch that already existed may already have a pull request, so it is asked about once"
        );
    }

    /// The one-shot pull-request check is reachable directly (several triggers
    /// route into it), so it refuses a standalone id itself rather than
    /// relying on the batched enumerator having skipped it.
    #[test]
    fn a_one_shot_pull_request_check_refuses_a_standalone_agent() {
        let (mut engine, _tmp, _folder) = engine_with_a_standalone_agent();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.spawn_pr_check_for_session("sa1", Duration::from_secs(0));
        assert!(
            !engine.is_in_flight(&InFlightKey::PrCheck("sa1".to_string())),
            "no gh call may be dispatched for an agent with no branch"
        );
        assert!(
            !engine.pr_last_checked.contains_key("sa1"),
            "and it must not even stamp a debounce, which would imply a check happened"
        );
    }

    fn init_plain_repo(path: &std::path::Path) {
        let out = crate::git::test_support::git_command()
            .args(["init"])
            .current_dir(path)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git init failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn prepare_branch_rename_rejects_empty_and_malformed_names() {
        // Validation is core-owned: an empty (or whitespace-only) name and a
        // malformed one are both refused before any state change, so the
        // optimistic title is never written for an invalid request.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("keep-me".into());
        engine.sessions.push(session);

        for empty in ["", "   "] {
            let plan = engine.prepare_branch_rename(
                "s1",
                empty,
                crate::engine::BranchRename::AlsoTheBranch,
            );
            assert_eq!(
                plan,
                BranchRenamePlan::Rejected(BranchRenameRejection::EmptyName)
            );
        }
        let plan =
            engine.prepare_branch_rename("s1", "-nope", crate::engine::BranchRename::AlsoTheBranch);
        assert_eq!(
            plan,
            BranchRenamePlan::Rejected(BranchRenameRejection::MalformedName)
        );

        // Nothing was mutated by a refused request.
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s.title.as_deref(), Some("keep-me"));
        assert_eq!(s.branch_name().expect("managed test session"), "old-branch");
        assert!(engine.rename_expected.is_empty());
    }

    #[test]
    fn prepare_branch_rename_rejects_when_rename_in_flight() {
        // The overlap guard mirrors `apply_rename_session`: a second concurrent
        // rename for the same session is refused so two `git branch -m` runs
        // can't race on one worktree.
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "p1", "old-branch"));
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));

        let plan = engine.prepare_branch_rename(
            "s1",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
        );
        assert_eq!(
            plan,
            BranchRenamePlan::Rejected(BranchRenameRejection::AlreadyInFlight)
        );
    }

    #[test]
    fn prepare_branch_rename_title_only_writes_title_and_requests_sync() {
        // `rename_branch == false`: the display title is written and persisted,
        // the branch is left alone, and the surface is asked to refresh
        // branch-sync (matching the pre-extraction `else` arm).
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("before".into());
        engine.sessions.push(session);

        let plan =
            engine.prepare_branch_rename("s1", "  after  ", crate::engine::BranchRename::NameOnly);
        assert_eq!(
            plan,
            BranchRenamePlan::TitleWritten {
                name: "after".into(),
                sync_branches: true,
            }
        );

        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s.title.as_deref(), Some("after"), "title written");
        assert_eq!(
            s.branch_name().expect("managed test session"),
            "old-branch",
            "branch untouched"
        );
        assert!(
            engine.rename_expected.is_empty(),
            "no expectation for a title-only change"
        );
        assert!(
            !engine.is_in_flight(&InFlightKey::BranchRename("s1".into())),
            "prepare must not mark in-flight; the worker spawn does"
        );
        // The title write was persisted (reload sees it).
        let loaded = engine.session_store.load_sessions().expect("load");
        let stored = loaded.iter().find(|s| s.id == "s1").expect("stored s1");
        assert_eq!(stored.title.as_deref(), Some("after"));
    }

    #[test]
    fn prepare_branch_rename_noop_when_name_equals_branch() {
        // A branch rename whose new name already equals the current branch is a
        // no-op on git: the title is written but no expectation is stashed and
        // the surface is NOT asked to sync (matching the name-equals-branch
        // early return).
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "p1", "same-branch"));

        let plan = engine.prepare_branch_rename(
            "s1",
            "same-branch",
            crate::engine::BranchRename::AlsoTheBranch,
        );
        assert_eq!(
            plan,
            BranchRenamePlan::TitleWritten {
                name: "same-branch".into(),
                sync_branches: false,
            }
        );
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.title, None,
            "the label follows the branch rather than a copy of its name"
        );
        assert!(engine.rename_expected.is_empty());
    }

    #[test]
    fn prepare_branch_rename_dispatches_and_stashes_expectation() {
        // The real-rename path: the optimistic title is written, the expectation
        // is stashed (so branch-sync skips our own in-progress rename), and the
        // dispatch carries exactly the parameters the surface hands to
        // `git::rename_branch`, plus the pre-write title for the unwind path.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("previous-title".into());
        engine.sessions.push(session);

        let plan = engine.prepare_branch_rename(
            "s1",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
        );
        assert_eq!(
            plan,
            BranchRenamePlan::RenameBranch(BranchRenameDispatch {
                session_id: "s1".into(),
                worktree_path: "/tmp/s1-worktree".into(),
                old_branch: "old-branch".into(),
                new_branch: "new-name".into(),
                previous_title: Some("previous-title".into()),
            })
        );

        // Optimistic title written; expectation stashed; in-flight NOT yet set.
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s.title.as_deref(), Some("new-name"));
        let exp = engine
            .rename_expected
            .get("s1")
            .expect("expectation stashed");
        assert_eq!(exp.old_branch, "old-branch");
        assert_eq!(exp.new_branch, "new-name");
        assert!(!engine.is_in_flight(&InFlightKey::BranchRename("s1".into())));

        // The unwind primitive restores the pre-write title and drops the stash.
        engine.revert_optimistic_rename("s1", Some("previous-title".into()));
        assert!(engine.rename_expected.is_empty());
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s.title.as_deref(), Some("previous-title"));
    }

    #[test]
    fn prepare_branch_rename_noop_when_session_missing() {
        // If the session vanished, prepare mutates nothing and returns Noop so
        // the surface stays silent (the pre-extraction early return).
        let (mut engine, _tmp) = test_engine();
        let plan = engine.prepare_branch_rename(
            "ghost",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
        );
        assert_eq!(plan, BranchRenamePlan::Noop);
        assert!(engine.rename_expected.is_empty());
    }

    #[test]
    fn validate_project_add_path_rejects_repo_subdirectories_and_git_dirs() {
        // Catches the goal-5 gate missing (a subfolder registered as a
        // project) plus the panel's hole (<repo>/.git accepted because
        // --show-toplevel fails there and the gate fails open).
        let (engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().unwrap();
        init_plain_repo(repo.path());
        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();

        let err = engine
            .validate_project_add_path(sub.to_string_lossy().as_ref())
            .expect_err("a repo subdirectory must be rejected");
        assert!(
            err.contains("is inside the git repository at"),
            "error must name the root, got: {err}"
        );
        assert!(
            err.contains(
                repo.path()
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .as_ref()
            ),
            "error must contain the repo root path, got: {err}"
        );

        let git_dir = repo.path().join(".git");
        let err = engine
            .validate_project_add_path(git_dir.to_string_lossy().as_ref())
            .expect_err("<repo>/.git must be rejected");
        assert!(
            err.contains("git's internal directory"),
            "error must explain the git-dir rejection, got: {err}"
        );
    }

    #[test]
    fn validate_project_add_path_still_accepts_a_bare_repo_root() {
        // Bare-repo roots stay accepted.
        let (engine, _tmp) = test_engine();
        let bare = tempfile::tempdir().unwrap();
        let out = crate::git::test_support::git_command()
            .args(["init", "--bare"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        engine
            .validate_project_add_path(bare.path().to_string_lossy().as_ref())
            .expect("a bare repository root must remain addable");
    }

    #[test]
    fn validate_project_init_path_rejects_everything_but_a_plain_folder() {
        // Catches `git init` atop or inside existing repositories.
        let (mut engine, _tmp) = test_engine();

        let repo = tempfile::tempdir().unwrap();
        init_plain_repo(repo.path());
        let err = engine
            .validate_project_init_path(repo.path().to_string_lossy().as_ref())
            .expect_err("a work-tree root must not be re-initialized");
        assert!(err.contains("already a git repository"), "got: {err}");

        let bare = tempfile::tempdir().unwrap();
        let out = crate::git::test_support::git_command()
            .args(["init", "--bare"])
            .current_dir(bare.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let err = engine
            .validate_project_init_path(bare.path().to_string_lossy().as_ref())
            .expect_err("a bare root must not be re-initialized");
        assert!(err.contains("already a git repository"), "got: {err}");

        let sub = repo.path().join("src");
        std::fs::create_dir(&sub).unwrap();
        let err = engine
            .validate_project_init_path(sub.to_string_lossy().as_ref())
            .expect_err("a repo subdirectory must not be initialized");
        assert!(
            err.contains("is inside the git repository at"),
            "got: {err}"
        );

        let err = engine
            .validate_project_init_path(repo.path().join(".git").to_string_lossy().as_ref())
            .expect_err("a .git directory must not be initialized");
        assert!(err.contains("git's internal directory"), "got: {err}");

        let err = engine
            .validate_project_init_path("/definitely/not/an/existing/folder")
            .expect_err("a nonexistent path must be rejected");
        assert!(err.contains("not an existing folder"), "got: {err}");

        // An already-registered plain folder must be rejected too.
        let plain = tempfile::tempdir().unwrap();
        let project = sample_project("p1", plain.path().to_string_lossy().as_ref());
        engine.projects.push(project);
        let err = engine
            .validate_project_init_path(plain.path().to_string_lossy().as_ref())
            .expect_err("an already-registered path must be rejected");
        assert!(err.contains("already registered"), "got: {err}");

        // And a fresh plain folder passes, returning the canonical path.
        let fresh = tempfile::tempdir().unwrap();
        let ok = engine
            .validate_project_init_path(fresh.path().to_string_lossy().as_ref())
            .expect("a plain folder must validate for init");
        assert_eq!(ok, fresh.path().canonicalize().unwrap());
    }

    #[test]
    fn session_is_streaming_rolls_up_any_tab() {
        let (mut engine, _tmp) = test_engine();
        // An extra tab of session s1 (its own tab id, session_id = s1) is streaming,
        // while the session-slot tab (s1) is idle.
        engine.agent_tabs.insert(
            TabId::new("s1-x"),
            AgentTab {
                id: "s1-x".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        engine
            .pty_activity
            .insert("s1-x".to_string(), Instant::now());

        assert!(
            !engine.is_agent_streaming("s1"),
            "the session-slot tab itself is idle"
        );
        assert!(
            engine.session_is_streaming("s1"),
            "the any-tab rollup must see the streaming extra tab"
        );
    }

    #[test]
    fn is_typing_honors_the_input_window_and_is_per_id() {
        let (mut engine, _tmp) = test_engine();

        // Fresh keystroke → typing.
        engine.pty_input.insert("a".to_string(), Instant::now());
        assert!(engine.is_typing("a"));

        // Older than the suppression window → not typing.
        engine.pty_input.insert(
            "b".to_string(),
            Instant::now()
                .checked_sub(AGENT_INPUT_SUPPRESSION_WINDOW + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        assert!(!engine.is_typing("b"));

        // No entry → not typing, and each id is independent of the others.
        assert!(!engine.is_typing("c"));
        assert!(
            engine.is_typing("a"),
            "one id aging out must not affect another id's typing state"
        );
    }

    #[test]
    fn session_is_typing_rolls_up_any_tab() {
        let (mut engine, _tmp) = test_engine();
        engine.agent_tabs.insert(
            TabId::new("s1-x"),
            AgentTab {
                id: "s1-x".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        // Only the extra tab is being typed into; the session-slot tab is idle.
        engine.pty_input.insert("s1-x".to_string(), Instant::now());
        assert!(
            !engine.is_typing("s1"),
            "the session-slot tab itself is not being typed into"
        );
        assert!(
            engine.session_is_typing("s1"),
            "the any-tab rollup must see the typed extra tab"
        );

        // Typing into the session-slot tab alone also rolls up.
        engine.pty_input.remove("s1-x");
        engine.pty_input.insert("s1".to_string(), Instant::now());
        assert!(engine.session_is_typing("s1"));
    }

    #[test]
    fn a_terminal_id_reads_as_working_or_typing_via_the_shared_predicates() {
        let (mut engine, _tmp) = test_engine();
        let tid = "term-1";

        // Fresh output and no input: the terminal is working. Terminals never
        // emit OSC progress, so is_agent_streaming reduces to fresh, non-echo
        // output. No terminal special-casing is needed.
        engine.pty_activity.insert(tid.to_string(), Instant::now());
        assert!(
            engine.is_agent_streaming(tid),
            "fresh terminal output reads as working"
        );
        assert!(!engine.is_typing(tid));

        // A keystroke within the window flips it to typing and voids working: the
        // echo of the user's own typing must not read as the terminal working.
        engine.note_pty_input(tid);
        assert!(engine.is_typing(tid), "a fresh keystroke reads as typing");
        assert!(
            !engine.is_agent_streaming(tid),
            "the typing echo must not read as the terminal working"
        );
    }

    #[test]
    fn is_agent_streaming_honors_the_hysteresis_window() {
        let (mut engine, _tmp) = test_engine();

        // Fresh activity → streaming.
        engine
            .pty_activity
            .insert("fresh".to_string(), Instant::now());
        assert!(engine.is_agent_streaming("fresh"));

        // Stamped past the window → not streaming.
        engine.pty_activity.insert(
            "stale".to_string(),
            Instant::now()
                .checked_sub(AGENT_STREAMING_WINDOW + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        assert!(!engine.is_agent_streaming("stale"));

        // No entry at all → not streaming.
        assert!(!engine.is_agent_streaming("absent"));
    }

    #[test]
    fn recent_typing_voids_the_streaming_indicator() {
        let (mut engine, _tmp) = test_engine();

        // Fresh output activity reads as streaming on its own.
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        assert!(engine.is_agent_streaming("s1"));

        // The user typing into the agent echoes back as that same output, so a
        // keystroke within the suppression window voids the indicator.
        engine.note_pty_input("s1");
        assert!(
            !engine.is_agent_streaming("s1"),
            "recent typing must void the streaming indicator"
        );
    }

    #[test]
    fn suppression_window_outlasts_streaming_window() {
        // The feature relies on the input-suppression window being strictly
        // longer than the output hysteresis: the echo of the last keystroke
        // must fully age out of pty_activity before suppression lifts, or the
        // indicator would flicker back on right after typing. Guard the
        // invariant so a future tweak to either constant can't silently break
        // it.
        assert!(AGENT_INPUT_SUPPRESSION_WINDOW > AGENT_STREAMING_WINDOW);
    }

    #[test]
    fn streaming_returns_once_the_input_window_lapses() {
        let (mut engine, _tmp) = test_engine();

        // Output is fresh, but the last keystroke is older than the suppression
        // window: genuine ongoing output must read as streaming again.
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        engine.pty_input.insert(
            "s1".to_string(),
            Instant::now()
                .checked_sub(AGENT_INPUT_SUPPRESSION_WINDOW + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        assert!(
            engine.is_agent_streaming("s1"),
            "once the input window lapses, ongoing output reads as streaming"
        );
    }

    #[test]
    fn progress_report_overrides_working_true() {
        let (mut engine, _tmp) = test_engine();
        // No output activity at all, but a fresh progress report says "working".
        engine.pty_progress.insert(
            TabId::new("s1"),
            ProgressReport {
                working: true,
                at: Instant::now(),
            },
        );
        assert!(
            engine.is_agent_streaming("s1"),
            "a fresh working progress report must light the indicator"
        );
    }

    #[test]
    fn visible_output_overrides_a_false_progress_report() {
        let (mut engine, _tmp) = test_engine();
        // TEXT WINS: real visible output (pty_activity, stamped only on visible grid
        // changes) means the agent is producing work, even if its own OSC 9;4 report
        // claims "idle". An agent that misreports or stops reporting while still
        // printing must still light the indicator.
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        engine.pty_progress.insert(
            TabId::new("s1"),
            ProgressReport {
                working: false,
                at: Instant::now(),
            },
        );
        assert!(
            engine.is_agent_streaming("s1"),
            "live visible output must override a stale-claiming idle progress report"
        );
    }

    #[test]
    fn typing_echo_defers_to_the_progress_report() {
        let (mut engine, _tmp) = test_engine();
        // Recent output that is merely the echo of the user's keystrokes is voided,
        // so the OSC report is consulted as the fallback. A fresh "working" report
        // then lights it (the agent is thinking about what the user just typed).
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        engine.pty_input.insert("s1".to_string(), Instant::now());
        engine.pty_progress.insert(
            TabId::new("s1"),
            ProgressReport {
                working: true,
                at: Instant::now(),
            },
        );
        assert!(
            engine.is_agent_streaming("s1"),
            "with output suppressed as typing echo, a fresh working report wins"
        );
    }

    #[test]
    fn stale_progress_report_falls_back_to_heuristic() {
        let (mut engine, _tmp) = test_engine();
        // The last progress report is older than the authority window, so the
        // output-activity heuristic takes over again.
        engine.pty_progress.insert(
            TabId::new("s1"),
            ProgressReport {
                working: true,
                at: Instant::now()
                    .checked_sub(PROGRESS_AUTHORITY_WINDOW + Duration::from_millis(50))
                    .expect("the monotonic clock reads later than the rewind"),
            },
        );
        assert!(
            !engine.is_agent_streaming("s1"),
            "a stale report grants no authority; with no activity the agent is idle"
        );

        // With fresh activity and the same stale report, the heuristic lights it.
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        assert!(
            engine.is_agent_streaming("s1"),
            "a stale report must not suppress genuine ongoing output"
        );
    }

    /// The SGR wheel report a viewer forwards to a child that has mouse
    /// reporting on. One notch of scroll, at an arbitrary cell.
    const WHEEL_REPORT: &[u8] = b"\x1b[<64;10;5M";

    /// An SGR MOTION report: the pointer moved with no button held (bit 32 set,
    /// button bits 3 = "no button"). An app using any-event tracking gets one of
    /// these for every cell the pointer crosses.
    const MOTION_REPORT: &[u8] = b"\x1b[<35;10;5M";

    #[test]
    fn moving_the_pointer_arms_no_suppression_at_all() {
        let (mut engine, _tmp) = test_engine();

        engine.note_pty_write("s1", MOTION_REPORT);

        assert!(!engine.is_typing("s1"), "moving the pointer is not typing");
        assert!(
            !engine.recent_pointer_input("s1"),
            "motion is not a discrete user action and fires continuously, so it \
             must not suppress the working inference at all"
        );
    }

    /// An SGR BUTTON report: the left button pressed, the shape of a click or a
    /// phone tap.
    const CLICK_REPORT: &[u8] = b"\x1b[<0;10;5M";

    #[test]
    fn a_forwarded_pointer_report_is_never_typing() {
        let (mut engine, _tmp) = test_engine();

        assert_eq!(
            engine.note_pty_write("s1", WHEEL_REPORT),
            crate::pty::PtyWriteKind::Pointer(crate::pty::PointerReport::Wheel)
        );
        assert!(
            !engine.is_typing("s1"),
            "scrolling is not typing: a forwarded wheel must never light Typing"
        );
        assert!(
            !engine.pty_input.contains_key("s1"),
            "a pointer report must not stamp the typing window at all"
        );
        assert!(
            engine.recent_pointer_input("s1"),
            "it must stamp the pointer window instead"
        );
    }

    /// Whether a run was used is asked of every write somebody caused, a
    /// pointer report and a macro included, and marking it never touches the
    /// typing window; a write nobody caused marks nothing.
    #[test]
    fn every_write_but_automatic_traffic_marks_the_run_used() {
        let (mut engine, _tmp) = test_engine();

        engine.note_pty_write("auto", b"\x1b[I");
        engine.note_pty_write("auto", b"\x1b[O");
        engine.note_pty_write("auto", b"");
        assert!(
            !engine.pty_run_was_used("auto"),
            "a focus report or an empty write is nobody using the run"
        );

        engine.note_pty_write("click", CLICK_REPORT);
        assert!(engine.pty_run_was_used("click"), "a click is use");
        assert!(!engine.is_typing("click"), "and it still is not typing");

        engine.note_pty_used("macro", b"/exit\x1b\r");
        assert!(engine.pty_run_was_used("macro"), "a macro is use");
        assert!(
            !engine.pty_input.contains_key("macro"),
            "marking use must leave the typing window alone"
        );

        engine.note_pty_write("keys", b"q");
        assert!(engine.pty_run_was_used("keys"), "a keystroke is use");
    }

    /// A click causes one repaint and is over, so it must hand the heuristic
    /// back promptly: a user who clicks something that STARTS work should see
    /// the Working cue appear within a moment, not after a second and a quarter.
    /// A scroll is continuous and keeps its long window.
    #[test]
    fn a_click_stops_suppressing_long_before_a_scroll_does() {
        assert!(
            POINTER_CLICK_REPAINT_WINDOW < POINTER_REPAINT_WINDOW,
            "a click is one discrete act; a scroll keeps going"
        );

        let (mut engine, _tmp) = test_engine();
        engine.note_pty_write("click", CLICK_REPORT);
        engine.note_pty_write("wheel", WHEEL_REPORT);

        // Both suppress right away.
        assert!(engine.recent_pointer_input("click"));
        assert!(engine.recent_pointer_input("wheel"));

        // Age both by a hair over the click window, without sleeping.
        let aged = POINTER_CLICK_REPAINT_WINDOW + Duration::from_millis(50);
        for id in ["click", "wheel"] {
            let stamp = engine.pty_pointer.get_mut(id).expect("stamp");
            stamp.at -= aged;
        }

        assert!(
            !engine.recent_pointer_input("click"),
            "the click's short window has lapsed"
        );
        assert!(
            engine.recent_pointer_input("wheel"),
            "the wheel's long window has not"
        );
    }

    /// Motion arms nothing, so it can never blank a working agent no matter how
    /// many reports an any-event-tracking app sends.
    #[test]
    fn a_busy_agent_stays_working_while_the_pointer_moves_over_it() {
        let (mut engine, _tmp) = test_engine();

        for _ in 0..20 {
            assert_eq!(
                engine.note_pty_write("s1", MOTION_REPORT),
                crate::pty::PtyWriteKind::Pointer(crate::pty::PointerReport::Motion)
            );
        }
        engine.pty_activity.insert("s1".to_string(), Instant::now());

        assert!(
            !engine.pty_pointer.contains_key("s1"),
            "motion must not even create a pointer entry"
        );
        assert!(
            engine.is_agent_streaming("s1"),
            "moving the mouse across a busy agent's pane must not read as idle"
        );
    }

    #[test]
    fn a_repaint_after_a_forwarded_wheel_is_not_working_without_a_progress_report() {
        let (mut engine, _tmp) = test_engine();

        // The user scrolls a child that owns the mouse. It repaints its whole
        // grid, so `pty_activity` is stamped, but that output is the user's own
        // scroll coming back, not the agent starting work.
        engine.note_pty_write("s1", WHEEL_REPORT);
        // Reuse the pointer stamp's OWN instant for the activity stamp rather
        // than reading the clock a second time. Two adjacent `Instant::now()`
        // calls make the assertion depend on how long the gap between these two
        // lines happened to be: the activity window outlives the pointer one, so
        // a slow enough gap would lapse the suppression and invert the result.
        let scrolled_at = engine.pty_pointer["s1"].at;
        engine.pty_activity.insert("s1".to_string(), scrolled_at);

        assert!(
            !engine.is_agent_streaming("s1"),
            "a repaint provoked by the user's own scroll must not read as working"
        );
    }

    /// While the heuristic is suppressed the agent's own report decides, in BOTH
    /// directions. The `false` half is what gives this test teeth: with fresh
    /// activity and no suppression the streaming branch would return true, so
    /// removing the suppression fails it. (The `true` half alone could not: the
    /// old code returned true through the streaming branch anyway.)
    #[test]
    fn a_scrolled_agent_defers_to_its_own_progress_report_in_both_directions() {
        for (reported, expected) in [(true, true), (false, false)] {
            let (mut engine, _tmp) = test_engine();

            engine.note_pty_write("s1", WHEEL_REPORT);
            let scrolled_at = engine.pty_pointer["s1"].at;
            engine.pty_activity.insert("s1".to_string(), scrolled_at);
            engine.pty_progress.insert(
                TabId::new("s1"),
                ProgressReport {
                    working: reported,
                    at: scrolled_at,
                },
            );

            assert_eq!(
                engine.is_agent_streaming("s1"),
                expected,
                "a scrolled agent reporting working={reported} must read as {expected}, \
                 whatever the repaint text says"
            );
        }
    }

    #[test]
    fn the_heuristic_returns_once_the_pointer_window_lapses() {
        let (mut engine, _tmp) = test_engine();

        engine.pty_activity.insert("s1".to_string(), Instant::now());
        engine.pty_pointer.insert(
            "s1".to_string(),
            PointerStamp {
                at: Instant::now()
                    .checked_sub(POINTER_REPAINT_WINDOW + Duration::from_millis(50))
                    .expect("the monotonic clock reads later than the rewind"),
                window: POINTER_REPAINT_WINDOW,
            },
        );

        assert!(
            engine.is_agent_streaming("s1"),
            "once scrolling stops, ongoing output reads as working again"
        );
    }

    #[test]
    fn note_pty_write_routes_each_kind_to_its_own_window() {
        let (mut engine, _tmp) = test_engine();

        // A real keystroke keeps its existing meaning exactly: it lights Typing
        // and suppresses the echo, and it touches the pointer window not at all.
        engine.pty_activity.insert("s1".to_string(), Instant::now());
        assert_eq!(
            engine.note_pty_write("s1", b"x"),
            crate::pty::PtyWriteKind::Typing
        );
        assert!(engine.is_typing("s1"));
        assert!(!engine.recent_pointer_input("s1"));
        assert!(
            !engine.is_agent_streaming("s1"),
            "typing still suppresses its own echo, unchanged"
        );

        // A focus report is neither, and stamps nothing.
        assert_eq!(
            engine.note_pty_write("s2", b"\x1b[I"),
            crate::pty::PtyWriteKind::Ignored
        );
        assert!(!engine.is_typing("s2"));
        assert!(!engine.recent_pointer_input("s2"));
    }

    #[test]
    fn note_agent_viewed_clears_attention_immediately() {
        let (mut engine, _tmp) = test_engine();
        engine.needs_attention.insert(TabId::new("s1"));
        assert!(engine.tab_needs_attention("s1"));
        engine.note_agent_viewed("s1");
        assert!(
            !engine.tab_needs_attention("s1"),
            "looking at a tab must clear its attention flag at once"
        );
    }

    #[test]
    fn attention_engaged_covers_viewing_and_typing() {
        let now = Instant::now();
        let mut viewed = HashMap::new();
        let mut typed = HashMap::new();

        // Nothing recorded → not engaged.
        assert!(!attention_engaged(
            &viewed,
            &typed,
            TabIdRef::new("s1"),
            now
        ));

        // Fresh view → engaged.
        viewed.insert(TabId::new("s1"), now);
        assert!(attention_engaged(&viewed, &typed, TabIdRef::new("s1"), now));

        // Stale view → not engaged.
        viewed.insert(
            TabId::new("s1"),
            now.checked_sub(ATTENTION_ENGAGED_WINDOW + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        assert!(!attention_engaged(
            &viewed,
            &typed,
            TabIdRef::new("s1"),
            now
        ));

        // Fresh typing alone → engaged.
        typed.insert("s1".to_string(), now);
        assert!(attention_engaged(&viewed, &typed, TabIdRef::new("s1"), now));

        // Stale typing → not engaged.
        typed.insert(
            "s1".to_string(),
            now.checked_sub(AGENT_INPUT_SUPPRESSION_WINDOW + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        assert!(!attention_engaged(
            &viewed,
            &typed,
            TabIdRef::new("s1"),
            now
        ));
    }

    #[test]
    fn clear_tab_runtime_drops_attention_and_progress() {
        let (mut engine, _tmp) = test_engine();
        engine.needs_attention.insert(TabId::new("s1"));
        engine.pty_progress.insert(
            TabId::new("s1"),
            ProgressReport {
                working: true,
                at: Instant::now(),
            },
        );
        engine.agent_viewed.insert(TabId::new("s1"), Instant::now());
        engine.clear_tab_runtime(TabIdRef::new("s1"));
        assert!(!engine.tab_needs_attention("s1"));
        assert!(!engine.pty_progress.contains_key(TabIdRef::new("s1")));
        assert!(!engine.agent_viewed.contains_key(TabIdRef::new("s1")));
    }

    #[test]
    fn note_agent_viewed_if_known_gates_on_a_real_tab() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine.needs_attention.insert(TabId::new("s1-slot"));

        // A bogus id (stale deep link, race, retry) is a no-op: it neither stamps
        // `agent_viewed` nor touches the flag.
        engine.note_agent_viewed_if_known("does-not-exist");
        assert!(
            engine.agent_viewed.is_empty(),
            "a bogus id must not leak an agent_viewed entry"
        );
        assert!(engine.tab_needs_attention("s1-slot"));

        // A real tab id both stamps engagement and clears the flag.
        engine.note_agent_viewed_if_known("s1-slot");
        assert!(engine.agent_viewed.contains_key(TabIdRef::new("s1-slot")));
        assert!(!engine.tab_needs_attention("s1-slot"));
    }

    #[test]
    fn apply_attention_decision_sets_flag_when_not_engaged() {
        let mut set = HashSet::new();
        apply_attention_decision(
            &mut set,
            &[TabId::new("s1")],
            crate::engine::AttentionIndicator::On,
            |_| false,
        );
        assert!(
            set.contains(TabIdRef::new("s1")),
            "a fired, unengaged tab must be flagged"
        );
    }

    #[test]
    fn apply_attention_decision_suppresses_and_clears_when_engaged() {
        let mut set = HashSet::new();
        set.insert(TabId::new("s1"));
        // Engaged: the fired signal is suppressed AND the existing flag is cleared.
        apply_attention_decision(
            &mut set,
            &[TabId::new("s1")],
            crate::engine::AttentionIndicator::On,
            |_| true,
        );
        assert!(
            !set.contains(TabIdRef::new("s1")),
            "engagement must both suppress the new signal and clear the old flag"
        );
    }

    #[test]
    fn apply_attention_decision_clears_stale_flag_without_a_new_signal() {
        let mut set = HashSet::new();
        set.insert(TabId::new("s1"));
        // No new signal this tick, but the user is now engaged → clear.
        apply_attention_decision(
            &mut set,
            &[],
            crate::engine::AttentionIndicator::On,
            |tab| tab.as_str() == "s1",
        );
        assert!(!set.contains(TabIdRef::new("s1")));
    }

    #[test]
    fn apply_attention_decision_retains_flag_while_unengaged() {
        let mut set = HashSet::new();
        set.insert(TabId::new("s1"));
        apply_attention_decision(&mut set, &[], crate::engine::AttentionIndicator::On, |_| {
            false
        });
        assert!(
            set.contains(TabIdRef::new("s1")),
            "an unviewed flag must persist across ticks"
        );
    }

    #[test]
    fn apply_attention_decision_disabled_clears_everything() {
        let mut set = HashSet::new();
        set.insert(TabId::new("s1"));
        apply_attention_decision(
            &mut set,
            &[TabId::new("s2")],
            crate::engine::AttentionIndicator::Off,
            |_| false,
        );
        assert!(set.is_empty(), "the feature being off must drop every flag");
    }

    // A one-shot child that emits, in stream order: a bell, an OSC 9 notification,
    // then an OSC 9;4 working progress report (progress LAST so observing it means
    // the earlier signals were already scanned). Used by the real-PTY smoke tests.
    const EMIT_SIGNALS: &str = "printf '\\007\\033]9;hi\\007\\033]9;4;1;50\\007X'";

    /// Spawn a tracked PTY that emits all three signals under `tab` and block until
    /// its progress report lands (proving the reader thread scanned the payload).
    fn seed_signaling_provider(engine: &mut Engine, tab: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("worktree dir");
        let args = vec!["-c".to_string(), EMIT_SIGNALS.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            tmp.path(),
            5,
            40,
            100,
            crate::pty::PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
            },
        )
        .expect("spawn signaling pty");
        engine.providers.insert(TabId::new(tab), client);
        for _ in 0..200 {
            if engine
                .providers
                .get(TabIdRef::new(tab))
                .and_then(super::super::pty::PtyClient::progress_report)
                .is_some()
            {
                return tmp;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for a progress report on {tab}");
    }

    #[test]
    fn poll_agent_signals_flags_attention_and_records_progress() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_indicator = true;
        engine.config.ui.attention_on_bell = true;
        let _wt = seed_signaling_provider(&mut engine, "s1");

        engine.poll_agent_signals();

        assert!(
            engine.tab_needs_attention("s1"),
            "an unengaged agent that signalled must be flagged"
        );
        assert!(
            engine
                .pty_progress
                .get(TabIdRef::new("s1"))
                .expect("progress recorded")
                .working,
            "the 9;4;1 progress report must feed the working override"
        );
    }

    #[test]
    fn poll_agent_signals_suppresses_when_engaged() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_indicator = true;
        engine.config.ui.attention_on_bell = true;
        let _wt = seed_signaling_provider(&mut engine, "s1");

        // The user is looking at this tab right now.
        engine.note_agent_viewed("s1");
        engine.poll_agent_signals();

        assert!(
            !engine.tab_needs_attention("s1"),
            "a tab the user is viewing must not be flagged"
        );
        // Progress is still captured regardless of engagement.
        assert!(engine.pty_progress.contains_key(TabIdRef::new("s1")));
    }

    #[test]
    fn poll_agent_signals_disabled_records_progress_but_not_attention() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_indicator = false;
        let _wt = seed_signaling_provider(&mut engine, "s1");

        engine.poll_agent_signals();

        assert!(
            !engine.tab_needs_attention("s1"),
            "attention_indicator=false must record no attention"
        );
        assert!(
            engine
                .pty_progress
                .get(TabIdRef::new("s1"))
                .expect("progress recorded")
                .working,
            "progress still feeds the working indicator even with attention off"
        );
    }

    // A clipboard SET, a notification, and a progress report in one payload. The
    // trailing progress lets the seed helper wait for the reader thread to have
    // scanned (and thus filled the passthrough ring).
    const EMIT_PASSTHROUGH: &str =
        "printf '\\033]52;c;aGVsbG8=\\007\\033]9;hi\\007\\033]9;4;1;50\\007X'";

    fn seed_passthrough_provider(engine: &mut Engine, tab: &str) -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("worktree dir");
        let args = vec!["-c".to_string(), EMIT_PASSTHROUGH.to_string()];
        let client = PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &args,
            tmp.path(),
            5,
            40,
            100,
            crate::pty::PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
            },
        )
        .expect("spawn passthrough pty");
        engine.providers.insert(TabId::new(tab), client);
        // Gate readiness on the passthrough RING being non-empty, not on the
        // progress report. The reader loop sets the progress slot earlier in the
        // same scan pass than it pushes captures into the ring, so a progress-based
        // wait can observe a half-applied pass where the ring is still empty.
        // A non-empty ring proves the capture push completed.
        for _ in 0..200 {
            if engine
                .providers
                .get(TabIdRef::new(tab))
                .map_or(0, super::super::pty::PtyClient::passthrough_pending)
                > 0
            {
                return tmp;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for the passthrough emitter on {tab}");
    }

    #[test]
    fn take_host_passthrough_master_switch_drains_and_discards() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = false;
        let _wt = seed_passthrough_provider(&mut engine, "s1");

        let out = engine.take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Plain);
        assert!(out.is_empty(), "master off forwards nothing");
        // The ring was still drained, so a later enable does not replay the backlog.
        engine.config.capabilities.passthrough = true;
        assert!(
            engine
                .take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Plain)
                .is_empty(),
            "no stale replay after toggling the master switch on"
        );
    }

    #[test]
    fn take_host_passthrough_clipboard_focused_gating() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;
        engine.config.capabilities.clipboard_passthrough = "focused".to_string();
        let _wt = seed_passthrough_provider(&mut engine, "s1");

        // Not the focused tab: notify + progress forward, clipboard does not.
        let bg = engine.take_host_passthrough(Some("other"), crate::engine::PassthroughWrap::Plain);
        assert!(bg.windows(4).any(|w| w == b"]9;h"), "notify forwarded");
        assert!(
            !bg.windows(4).any(|w| w == b"]52;"),
            "background clipboard must not forward under focused"
        );

        // Focused tab: clipboard forwards too.
        let _wt2 = seed_passthrough_provider(&mut engine, "s1");
        let fg = engine.take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Plain);
        assert!(
            fg.windows(4).any(|w| w == b"]52;"),
            "focused clipboard must forward"
        );
    }

    #[test]
    fn take_host_passthrough_clipboard_off_and_always() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;

        engine.config.capabilities.clipboard_passthrough = "off".to_string();
        let _a = seed_passthrough_provider(&mut engine, "s1");
        let off = engine.take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Plain);
        // Prove the pipe is live before claiming the clipboard is not on it: a
        // forward of nothing at all also carries no `]52;`.
        assert!(
            off.windows(4).any(|w| w == b"]9;h"),
            "notify still forwards, so the passthrough pipe is live"
        );
        assert!(
            !off.windows(4).any(|w| w == b"]52;"),
            "clipboard off never forwards even for the focused tab"
        );

        engine.config.capabilities.clipboard_passthrough = "always".to_string();
        let _b = seed_passthrough_provider(&mut engine, "s1");
        let always =
            engine.take_host_passthrough(Some("other"), crate::engine::PassthroughWrap::Plain);
        assert!(
            always.windows(4).any(|w| w == b"]52;"),
            "clipboard always forwards even for a background tab"
        );
    }

    #[test]
    fn discard_passthrough_backlog_drops_without_forwarding() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;
        let _wt = seed_passthrough_provider(&mut engine, "s1");

        // Discard drains the ring but forwards nothing.
        engine.discard_passthrough_backlog();
        // A subsequent forward sees an empty ring: the backlog was not replayed.
        assert!(
            engine
                .take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Plain)
                .is_empty(),
            "discarded backlog must not be forwarded on the next drain"
        );
    }

    #[test]
    fn take_host_passthrough_tmux_wraps() {
        let (mut engine, _tmp) = test_engine();
        engine.config.capabilities.passthrough = true;
        let _wt = seed_passthrough_provider(&mut engine, "s1");

        let out = engine.take_host_passthrough(Some("s1"), crate::engine::PassthroughWrap::Tmux);
        assert!(
            out.starts_with(b"\x1bPtmux;"),
            "wrap_for_tmux must emit a tmux passthrough envelope"
        );
    }

    #[test]
    fn agent_reconnect_status_message_reads_as_completed() {
        let (mut engine, _tmp) = test_engine();
        engine
            .projects
            .push(crate::engine::test_support::sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feature");

        // Resume → a completed-action message naming provider, agent, project.
        // The AGENT is named by its display label (its title here), not by the
        // branch: a standalone agent has no branch, so every message that used
        // to reach for one now goes through the shared label rule.
        assert_eq!(
            engine
                .agent_reconnect_status_message(&session, crate::model::ConversationStart::Resume),
            "Resumed claude agent \"s1-title\" in project \"p1-name\"."
        );

        // Fresh → the no-resume variant, pointing at the provider's own resume
        // command rather than naming a slash command not every CLI has.
        assert_eq!(
            engine.agent_reconnect_status_message(&session, crate::model::ConversationStart::Fresh),
            "Started fresh claude session for agent \"s1-title\" in project \"p1-name\". \
             Your provider's own resume command can bring back an earlier conversation."
        );
    }

    #[test]
    fn refresh_terminal_foregrounds_is_a_noop_without_terminals() {
        let (mut engine, _tmp) = test_engine();
        assert!(engine.last_foreground_refresh.is_none());

        // First call stamps the timestamp even with nothing to probe, so the
        // throttle starts ticking from the first invocation.
        engine.refresh_terminal_foregrounds();
        let first = engine
            .last_foreground_refresh
            .expect("first refresh stamps the timestamp");

        // An immediate second call is throttled: the timestamp does not advance.
        engine.refresh_terminal_foregrounds();
        assert_eq!(
            engine.last_foreground_refresh,
            Some(first),
            "a second immediate refresh must be a throttled no-op"
        );
    }

    #[test]
    fn refresh_terminal_foregrounds_throttles_by_wall_clock() {
        let (mut engine, _tmp) = test_engine();

        // Spawn a real `cat` companion terminal: `foreground_process_name`
        // requires a live PTY master fd to call `tcgetpgrp`. `cat` is spawned
        // directly (no shell), so tcgetpgrp == the child pid and the foreground
        // probe returns None (shell-is-foreground). We assert on the THROTTLE,
        // not on the probe's value: faking tcgetpgrp is out of scope.
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feature");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        // First refresh runs and stamps the timestamp.
        engine.refresh_terminal_foregrounds();
        let first = engine
            .last_foreground_refresh
            .expect("first refresh stamps the timestamp");

        // Within the interval the refresh is skipped (timestamp unchanged).
        engine.refresh_terminal_foregrounds();
        assert_eq!(
            engine.last_foreground_refresh,
            Some(first),
            "a refresh within the interval must not run"
        );

        // Rewind the timestamp past the interval to simulate elapsed wall-clock
        // time, then the next call runs again and re-stamps.
        engine.last_foreground_refresh = Some(
            first
                .checked_sub(FOREGROUND_REFRESH_INTERVAL + Duration::from_millis(50))
                .expect("the monotonic clock reads later than the rewind"),
        );
        engine.refresh_terminal_foregrounds();
        let second = engine
            .last_foreground_refresh
            .expect("refresh after the interval re-stamps");
        assert!(
            second > first,
            "a refresh after the interval lapses must run and advance the timestamp"
        );
    }

    #[test]
    fn persist_projects_to_config_round_trips_runtime_projects() {
        let (mut engine, _tmp) = test_engine();
        // The patch path requires an existing file; create a minimal one.
        std::fs::write(&engine.paths.config_path, "# dux config\n").expect("seed config");

        let mut p1 = sample_project("p1", "/repo/one");
        p1.startup_command = Some("npm install".to_string());
        p1.env.insert("KEY".to_string(), "value".to_string());
        let mut p2 = sample_project("p2", "/repo/two");
        p2.explicit_default_provider = Some(ProviderKind::new("codex"));
        engine.projects.push(p1);
        engine.projects.push(p2);

        engine
            .persist_projects_to_config()
            .expect("persist projects to config");

        let saved = std::fs::read_to_string(&engine.paths.config_path).expect("read back");
        let parsed: Config = toml::from_str(&saved).expect("reparse");
        assert_eq!(parsed.projects.len(), 2);

        let one = parsed
            .projects
            .iter()
            .find(|p| p.id == "p1")
            .expect("p1 present");
        assert_eq!(one.startup_command.as_deref(), Some("npm install"));
        assert_eq!(one.env.get("KEY").map(String::as_str), Some("value"));

        let two = parsed
            .projects
            .iter()
            .find(|p| p.id == "p2")
            .expect("p2 present");
        assert_eq!(two.default_provider.as_deref(), Some("codex"));
    }

    #[test]
    fn persist_projects_to_config_writes_portable_home_path() {
        // A project under $HOME must be written to config.toml in the portable
        // `$HOME/...` form, not a machine-specific absolute path (project config is
        // portable desired state). The inline-Add handler is the single config
        // writer, so this guards against it pinning an absolute path.
        let Some(home) = home::home_dir() else {
            return; // no resolvable home in this environment; nothing to assert.
        };
        let (mut engine, _tmp) = test_engine();
        std::fs::write(&engine.paths.config_path, "# dux config\n").expect("seed config");

        let abs = home.join("code/myproject");
        let mut p = sample_project("ph", abs.to_string_lossy().as_ref());
        // sample_project sets an absolute path; ensure it is exactly under home.
        p.path = abs.to_string_lossy().into_owned();
        engine.projects.push(p);

        engine
            .persist_projects_to_config()
            .expect("persist projects to config");

        let saved = std::fs::read_to_string(&engine.paths.config_path).expect("read back");
        let parsed: Config = toml::from_str(&saved).expect("reparse");
        let entry = parsed
            .projects
            .iter()
            .find(|p| p.id == "ph")
            .expect("project present");
        assert_eq!(
            entry.path, "$HOME/code/myproject",
            "config must store the portable $HOME form, not an absolute path"
        );
    }

    // ── gh host probe ──────────────────────────────────────────────────────

    use super::test_support::settle_gh_probe;
    use crate::gh::probe_test_support::{stand_in_gh, stand_in_gh_serving};
    use crate::gh::{GhProbe, GitProtocol, GithubHostPolicy};

    fn eligible(engine: &Engine) -> GithubHostPolicy {
        engine.github_host_policy()
    }

    fn hosts(names: &[&str]) -> GithubHostPolicy {
        GithubHostPolicy::Hosts(names.iter().map(std::string::ToString::to_string).collect())
    }

    fn protocols(
        pairs: &[(&str, crate::gh::GitProtocol)],
    ) -> std::collections::BTreeMap<String, crate::gh::GitProtocol> {
        pairs.iter().map(|(h, p)| (h.to_string(), *p)).collect()
    }

    /// The off→on re-arm restores a pinned PR's badge immediately: the probe
    /// completion (the ONE place PR work is armed) re-seeds from the store, so
    /// the pin does not wait for the first sync cycle.
    #[test]
    fn probe_completion_reseeds_pinned_badges_from_the_store() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine
            .session_store
            .upsert_session(&sample_session("s1", "p1", "feat"))
            .expect("seed session");
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 12,
                host: "github.com".to_string(),
                owner_repo: "forker/Hello-World".to_string(),
                state: "OPEN".to_string(),
                title: "Pinned".to_string(),
                url: "https://github.com/forker/Hello-World/pull/12".to_string(),
            },
            crate::storage::SeededPr::Attached,
        );
        // The toggle-off path cleared the in-memory badge state.
        assert!(engine.agent_prs.is_empty());

        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: 0,
            outcome: GhProbe::Decided {
                available: true,
                policy: hosts(&["github.com"]),
                protocols: std::collections::BTreeMap::default(),
            },
        });

        assert_eq!(engine.shown_pr("s1").map(|p| p.number), Some(12));
        assert_eq!(engine.attached_pr("s1").map(|p| p.number), Some(12));
    }

    #[test]
    fn a_stale_probe_result_is_discarded_before_it_changes_anything() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_probe.generation = 2;
        engine.set_github_host_policy(hosts(&["git.company.example"]));
        engine.set_github_git_protocols(protocols(&[("git.company.example", GitProtocol::Ssh)]));
        engine.gh_status = GhStatus::Available;

        // An older probe finishing late, with a decisive but out-of-date answer.
        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: 1,
            outcome: GhProbe::Decided {
                available: false,
                policy: GithubHostPolicy::Hosts(std::collections::BTreeSet::default()),
                protocols: std::collections::BTreeMap::default(),
            },
        });
        assert_eq!(
            engine.github_git_protocols(),
            protocols(&[("git.company.example", GitProtocol::Ssh)]),
            "a late older answer must not change the protocols either",
        );

        assert_eq!(
            eligible(&engine),
            hosts(&["git.company.example"]),
            "the newer answer must survive a late older one",
        );
        assert_eq!(engine.gh_status, GhStatus::Available);

        // Including when the older probe ended in a panic rather than a normal
        // result: the synthesised event carries the same stamp and is dropped
        // by the same check.
        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: 1,
            outcome: GhProbe::Transient("gh host probe panicked: boom".to_string()),
        });
        assert_eq!(eligible(&engine), hosts(&["git.company.example"]));
        assert_eq!(engine.gh_status, GhStatus::Available);

        // The current probe's decisive answer replaces the whole map.
        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: GhProbe::Decided {
                available: true,
                policy: hosts(&["github.com"]),
                protocols: protocols(&[("github.com", GitProtocol::Https)]),
            },
        });
        assert_eq!(
            engine.github_git_protocols(),
            protocols(&[("github.com", GitProtocol::Https)]),
        );
    }

    #[test]
    fn the_first_probe_failing_transiently_reports_unavailable_rather_than_unknown() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        assert_eq!(engine.gh_status, GhStatus::Unknown);
        assert_eq!(eligible(&engine), GithubHostPolicy::DenyAll);

        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: GhProbe::Transient("timed out".to_string()),
        });

        assert_eq!(
            engine.gh_status,
            GhStatus::Unreachable,
            "the status must leave Unknown, and say dux could not ask rather \
             than claiming the user is logged out",
        );
        assert_eq!(
            eligible(&engine),
            GithubHostPolicy::DenyAll,
            "and nothing is eligible",
        );
    }

    #[test]
    fn a_transient_failure_leaves_the_previously_computed_policy_in_place() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.set_github_host_policy(hosts(&["git.company.example"]));
        engine.set_github_git_protocols(protocols(&[("git.company.example", GitProtocol::Ssh)]));

        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: GhProbe::Transient("failed to launch".to_string()),
        });

        assert_eq!(eligible(&engine), hosts(&["git.company.example"]));
        assert_eq!(
            engine.github_git_protocols(),
            protocols(&[("git.company.example", GitProtocol::Ssh)]),
        );
        assert_eq!(engine.gh_status, GhStatus::Available);
    }

    #[test]
    fn gh_disappearing_from_the_path_denies_every_host() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.set_github_host_policy(hosts(&["git.company.example"]));
        engine.set_github_git_protocols(protocols(&[("git.company.example", GitProtocol::Ssh)]));

        engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: GhProbe::NotInstalled,
        });
        assert!(engine.github_git_protocols().is_empty());

        assert_eq!(
            eligible(&engine),
            GithubHostPolicy::DenyAll,
            "a removed gh must not preserve the host set: dux can reach none of them",
        );
        assert_eq!(engine.gh_status, GhStatus::NotInstalled);
    }

    #[test]
    fn a_config_reload_that_enables_the_integration_re_runs_the_probe() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        // Journey: a user logged in to only their company server starts dux with
        // the integration off, then turns it on by editing the config. The
        // enterprise host must become eligible without a restart.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program = stand_in_gh_serving(dir.path(), &["git.company.example"]).into();
        engine.github_integration_enabled = false;
        engine.config.ui.github_integration = false;
        assert_eq!(eligible(&engine), GithubHostPolicy::DenyAll);

        let mut new_config = Config::default();
        new_config.ui.github_integration = true;
        engine
            .apply_reloaded_config(new_config)
            .expect("apply reloaded config");
        settle_gh_probe(&mut engine);

        assert_eq!(eligible(&engine), hosts(&["git.company.example"]));
        assert_eq!(engine.gh_status, GhStatus::Available);
    }

    #[test]
    fn a_config_reload_with_gh_already_working_is_not_a_transition() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        // Starting up is not an off-to-on transition and is already covered by
        // the surface's own boot probe, so a reload that changes nothing while
        // `gh` works must not fire another one.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 0").into();
        engine.github_integration_enabled = true;
        engine.config.ui.github_integration = true;
        engine.gh_status = GhStatus::Available;
        let before = engine.gh_probe.generation;

        let mut new_config = Config::default();
        new_config.ui.github_integration = true;
        engine
            .apply_reloaded_config(new_config)
            .expect("apply reloaded config");

        assert_eq!(engine.gh_probe.generation, before, "no new probe");
    }

    #[test]
    fn a_config_reload_re_asks_gh_while_it_is_unusable() {
        let _guard = crate::logger::level_test_guard();
        // A reload is the escape hatch out of Unreachable: it re-asks `gh`
        // rather than making the user wait out the retry timer.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program = stand_in_gh_serving(dir.path(), &["github.com"]).into();
        engine.github_integration_enabled = true;
        engine.config.ui.github_integration = true;
        engine.gh_status = GhStatus::Unreachable;

        let mut new_config = Config::default();
        new_config.ui.github_integration = true;
        engine
            .apply_reloaded_config(new_config)
            .expect("apply reloaded config");
        settle_gh_probe(&mut engine);

        assert_eq!(engine.gh_status, GhStatus::Available);
    }

    #[test]
    fn the_scheduled_re_check_recovers_from_a_transient_first_probe() {
        // An Unreachable first probe is not final: once the interval passes, the
        // tick every surface runs asks again, and GitHub features come back with
        // no restart.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.github_integration_enabled = true;
        engine.config.ui.github_probe_interval_secs = 30;
        engine.gh_status = GhStatus::Unreachable;
        engine.gh_probe.program = stand_in_gh_serving(dir.path(), &["github.com"]).into();

        engine.gh_probe.last_probe_at = Some(Instant::now());
        engine.poll_gh_probe_schedule();
        assert_eq!(
            engine.gh_probe.generation, 0,
            "nothing is due until the interval has passed",
        );

        engine.gh_probe.last_probe_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(31))
                .expect("the monotonic clock reads later than the rewind"),
        );
        engine.poll_gh_probe_schedule();
        assert_eq!(engine.gh_probe.generation, 1, "the re-check was spawned");
        settle_gh_probe(&mut engine);
        assert_eq!(engine.gh_status, GhStatus::Available);

        // And it stops asking, because there is nothing left to recover.
        engine.gh_probe.last_probe_at = Some(
            Instant::now()
                .checked_sub(Duration::from_secs(31))
                .expect("the monotonic clock reads later than the rewind"),
        );
        engine.poll_gh_probe_schedule();
        assert_eq!(engine.gh_probe.generation, 1, "no further probes");
    }

    /// Collect the reactions of one settled probe, flattened out of `Multi`.
    fn probe_reactions(engine: &mut Engine, outcome: GhProbe) -> Vec<EventReaction> {
        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome,
        });
        match reaction {
            EventReaction::Multi(reactions) => reactions,
            EventReaction::Nothing => Vec::new(),
            other => vec![other],
        }
    }

    #[test]
    fn a_gain_publishes_without_saying_anything() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Unreachable;

        let reactions = probe_reactions(
            &mut engine,
            GhProbe::Decided {
                available: true,
                policy: GithubHostPolicy::LegacyNameRule,
                protocols: std::collections::BTreeMap::default(),
            },
        );
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::GhAvailabilityChanged { available: true })),
            "the browser is told to refetch the document carrying gh_available",
        );
        assert!(
            !reactions
                .iter()
                .any(|r| matches!(r, EventReaction::Status(_))),
            "gh working is the expected state; the controls coming back are the signal",
        );

        // A second probe that answers the same way is not a transition, so it
        // says nothing: a re-check every few minutes must not be a toast every
        // few minutes.
        let repeat = probe_reactions(
            &mut engine,
            GhProbe::Decided {
                available: true,
                policy: GithubHostPolicy::LegacyNameRule,
                protocols: std::collections::BTreeMap::default(),
            },
        );
        assert!(repeat.is_empty(), "a repeat answer says nothing");
    }

    #[test]
    fn losing_gh_says_why_and_names_the_retry() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.config.ui.github_probe_interval_secs = 300;

        let reactions = probe_reactions(&mut engine, GhProbe::NotInstalled);
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::GhAvailabilityChanged { available: false }))
        );
        let status = reactions
            .iter()
            .find_map(|r| match r {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("a status");
        assert!(
            status.message.contains("cli.github.com"),
            "the sentence must say what to do: {}",
            status.message,
        );
        assert!(
            status.message.contains("300s"),
            "and that dux keeps trying: {}",
            status.message,
        );
    }

    #[test]
    fn an_on_demand_re_check_answers_even_when_nothing_changed() {
        // Somebody pressed a button. "Still not working, here is why" is an
        // answer; silence is not.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.github_integration_enabled = true;
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 1").into();
        engine.gh_status = GhStatus::NotAuthenticated;

        let asked = engine.request_gh_recheck();
        assert_eq!(
            asked.key.as_deref(),
            Some(crate::engine::events::GH_AVAILABILITY_STATUS_KEY),
            "the request and its outcome share one key, so one replaces the other",
        );
        assert_eq!(engine.gh_probe.generation, 1, "the probe was spawned");

        let reactions = probe_reactions(&mut engine, GhProbe::Transient("HTTP 403".to_string()));
        let status = reactions
            .iter()
            .find_map(|r| match r {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("an on-demand re-check reports its outcome");
        assert!(
            status.message.contains("403"),
            "and names the real reason: {}",
            status.message,
        );
        assert!(
            !reactions
                .iter()
                .any(|r| matches!(r, EventReaction::GhAvailabilityChanged { .. })),
            "nothing changed, so nothing is republished",
        );
    }

    #[test]
    fn an_on_demand_re_check_with_the_integration_off_asks_nothing() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = false;

        let status = engine.request_gh_recheck();
        assert_eq!(engine.gh_probe.generation, 0, "no probe was spawned");
        assert!(
            status.message.contains("turned off"),
            "and it says why: {}",
            status.message,
        );
    }

    /// The integration can be switched off while the re-check it asked for is
    /// still running. The answer that lands then has to name the setting the
    /// user just changed, not accuse them of being logged out.
    #[test]
    fn an_outcome_landing_after_the_integration_was_turned_off_says_so() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.github_integration_enabled = true;
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 1").into();
        engine.gh_status = GhStatus::NotAuthenticated;

        engine.request_gh_recheck();
        engine.github_integration_enabled = false;

        let reactions = probe_reactions(
            &mut engine,
            GhProbe::Decided {
                available: false,
                policy: GithubHostPolicy::DenyAll,
                protocols: std::collections::BTreeMap::default(),
            },
        );
        let status = reactions
            .iter()
            .find_map(|r| match r {
                EventReaction::Status(status) => Some(status),
                _ => None,
            })
            .expect("an on-demand re-check reports its outcome");
        assert!(
            status.message.contains("turned off"),
            "the setting the user just changed is the reason: {}",
            status.message,
        );
        assert!(
            !status.message.contains("nobody is logged in"),
            "and gh's opinion of the login is beside the point: {}",
            status.message,
        );
    }

    #[test]
    fn a_probe_stamps_its_generation_before_it_is_spawned() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 0").into();
        engine.github_integration_enabled = true;

        engine.spawn_gh_status_check();
        assert_eq!(engine.gh_probe.generation, 1);
        engine.spawn_gh_status_check();
        assert_eq!(
            engine.gh_probe.generation, 2,
            "each spawn takes a fresh stamp, so two overlapping probes are ordered",
        );
    }

    /// A worker that never started posts no completion event, so the caller has
    /// to produce one. Without that the very first probe leaves the status stuck
    /// on Unknown, which the interface renders as neither available nor
    /// unavailable, and it has already burned a generation that will discard any
    /// older queued answer with nothing arriving to replace it.
    #[test]
    fn a_probe_whose_worker_cannot_start_still_reports_a_transient_result() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 0").into();
        engine.github_integration_enabled = true;
        engine.force_worker_spawn_failure = true;

        engine.spawn_gh_status_check();
        assert_eq!(engine.gh_probe.generation, 1, "the generation was burned");

        settle_gh_probe(&mut engine);
        assert_eq!(
            engine.gh_status,
            GhStatus::Unreachable,
            "a first probe that fails transiently must still leave Unknown",
        );
        assert_eq!(
            eligible(&engine),
            GithubHostPolicy::DenyAll,
            "and it decided nothing, so nothing became eligible",
        );
    }

    #[test]
    fn apply_reloaded_config_swaps_config_and_refreshes_state() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("tempdir");
        // The reload below flips the integration on, which now re-runs the host
        // probe. Point it at a harmless stand-in so the suite never shells out
        // to the real `gh`.
        engine.gh_probe.program = stand_in_gh(dir.path(), "exit 0").into();
        // Baseline differs from the values we'll reload.
        engine.config.ui.github_integration = false;
        engine.config.defaults.provider = "claude".to_string();
        engine.github_integration_enabled = false;

        let mut new_config = Config::default();
        new_config.ui.github_integration = true;
        new_config.defaults.provider = "codex".to_string();

        engine
            .apply_reloaded_config(new_config)
            .expect("apply reloaded config");

        assert!(engine.config.ui.github_integration);
        assert!(engine.github_integration_enabled);
        assert_eq!(engine.config.defaults.provider, "codex");
    }

    // -- Config writer on the engine: env and macros save through the queue. --

    #[test]
    fn persist_global_env_writes_through_queue() {
        let (mut engine, _tmp) = test_engine();
        let mut env = std::collections::BTreeMap::new();
        env.insert("API".into(), "k".into());
        engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("apply");
        assert_eq!(engine.config.env.get("API").map(String::as_str), Some("k"));
        engine.config_writer.flush();
        assert!(
            std::fs::read_to_string(&engine.paths.config_path)
                .unwrap()
                .contains("API = \"k\"")
        );
    }

    #[test]
    fn persist_global_env_rolls_back_on_write_failure() {
        // Eager save through a dead writer fails; the in-memory env must roll back
        // so it never diverges from disk.
        let (mut engine, _tmp) = test_engine();
        engine.config.env.insert("OLD".into(), "v".into());
        engine.config_writer =
            crate::config_queue::ConfigWriteQueue::with_dead_writer(&engine.paths.config_path);
        let mut env = std::collections::BTreeMap::new();
        env.insert("NEW".into(), "x".into());

        let reaction = engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("apply");
        match reaction {
            EventReaction::Status(update) => {
                assert_eq!(update.tone, crate::statusline::StatusTone::Error);
            }
            _ => panic!("expected Error status"),
        }
        // Rolled back to the previous env.
        assert_eq!(engine.config.env.get("OLD").map(String::as_str), Some("v"));
        assert!(!engine.config.env.contains_key("NEW"));
    }

    // -- Project add: SQLite rollback on config-write failure. --

    #[test]
    fn project_add_config_failure_removes_sqlite_row() {
        // Force a config-write failure by pointing the writer at a nonexistent
        // directory so save_eager gets an I/O error. The SQLite insert that
        // happens first must be rolled back so the project row does not survive.
        let (mut engine, _tmp) = test_engine();
        engine.config_writer =
            crate::config_queue::ConfigWriteQueue::new("/nonexistent/dir/cfg.toml".into());
        let before = engine.session_store.load_projects().unwrap().len();
        let project = test_support::sample_project("p1", "/tmp/p1");
        let _ = engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Add {
                project,
                status_message: "added".into(),
            }),
            status_op_id: None,
        });
        assert_eq!(
            engine.session_store.load_projects().unwrap().len(),
            before,
            "a failed config write must not leave a SQLite row"
        );
    }

    #[test]
    fn project_add_config_failure_does_not_resurrect_phantom_on_next_save() {
        // A rolled-back add must NOT pollute self.config.projects, so the
        // phantom project cannot be written to disk by the next unrelated eager
        // save (e.g. PersistGlobalEnv clones the config and writes it).
        let (mut engine, tmp) = test_engine();

        // Point the writer at a nonexistent path to force the initial add to fail.
        engine.config_writer =
            crate::config_queue::ConfigWriteQueue::new("/nonexistent/dir/cfg.toml".into());
        let project = test_support::sample_project("ghost", "/tmp/ghost");
        let _ = engine.apply(Command::PersistProject {
            action: Box::new(ProjectPersistenceAction::Add {
                project,
                status_message: "added".into(),
            }),
            status_op_id: None,
        });

        // Both self.projects and self.config.projects must not contain "ghost".
        assert!(
            !engine.projects.iter().any(|p| p.id == "ghost"),
            "ghost must not be in engine.projects after rollback"
        );
        assert!(
            !engine.config.projects.iter().any(|p| p.id == "ghost"),
            "ghost must not be in engine.config.projects after rollback"
        );

        // Swap in a working writer pointed at the real config path and fire an
        // unrelated eager save (PersistGlobalEnv). This clones self.config and
        // writes it: the ghost must NOT appear in the resulting file.
        let config_path = tmp.path().join("config.toml");
        engine.config_writer = crate::config_queue::ConfigWriteQueue::new(config_path.clone());
        let mut env = std::collections::BTreeMap::new();
        env.insert("K".into(), "v".into());
        engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("PersistGlobalEnv must succeed");
        engine.config_writer.flush();

        let on_disk = std::fs::read_to_string(&config_path).expect("config written");
        assert!(
            !on_disk.contains("ghost"),
            "ghost project must not appear in config after an unrelated save: {on_disk}"
        );
    }

    // -- Reload command deferral. --

    /// A test `ConfigSurface` whose `reload` posts a config carrying a known,
    /// distinguishing marker (`defaults.provider`) so a test can prove the
    /// reloaded config actually landed (and is not just `Config::default()`).
    /// Drives completion through the real `ReloadCompletionGuard` path.
    struct MarkerReloadSurface {
        provider: String,
    }

    impl crate::engine::ConfigSurface for MarkerReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(
            &self,
            _paths: DuxPaths,
            worker_tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
        ) {
            let mut config = Config::default();
            config.defaults.provider = self.provider.clone();
            crate::engine::ReloadCompletionGuard::new(worker_tx).complete(Ok(config));
        }

        fn recover_render(&self, config: &Config) -> String {
            crate::config_write::render_config_plain(config)
        }
    }

    /// The next reload completion off the worker lane, unprocessed. Other
    /// workers answer on the same channel in no fixed order, so whatever
    /// arrives ahead of it is applied first.
    fn next_reload_event(engine: &mut Engine) -> crate::worker::WorkerEvent {
        loop {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(30))
                .expect("a reload completes");
            if matches!(event, crate::worker::WorkerEvent::ConfigReloadReady(_)) {
                return event;
            }
            let _ = engine.process_worker_event(event);
        }
    }

    /// A reload's worker list is adopted only when the projects are as they
    /// were when the reload started: a base change that landed in between
    /// stands, and the apply builds the list again instead.
    #[test]
    fn a_reloads_project_list_is_not_adopted_over_a_later_change() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/srv/repo"));
        let built = engine.projects.clone();
        engine.reloaded_projects = Some(ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(built.clone()),
        });
        assert_eq!(engine.take_reloaded_projects(), Some(built.clone()));

        engine.reloaded_projects = Some(ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(built),
        });
        engine.projects[0].leading_branch = Some("changed-meanwhile".to_string());
        assert_eq!(engine.take_reloaded_projects(), None);
    }

    /// A branch-status poll landing during a reload is not a change the
    /// reload's list could undo: the worker's list is still adopted, with the
    /// poll's answer kept.
    #[test]
    fn a_branch_status_update_during_a_reload_still_adopts_its_list() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/srv/repo"));
        engine.reloaded_projects = Some(ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(engine.projects.clone()),
        });
        engine.projects[0].current_branch = "polled".to_string();
        engine.projects[0].branch_status = crate::model::ProjectBranchStatus::NotLeading;

        let adopted = engine.take_reloaded_projects().expect("adopted");
        assert_eq!(adopted[0].current_branch, "polled");
        assert_eq!(
            adopted[0].branch_status,
            crate::model::ProjectBranchStatus::NotLeading
        );
    }

    /// The worker read each checkout during the reload, so its branch wins
    /// unless a poll landed after the reload started.
    #[test]
    fn a_reload_keeps_the_branch_its_worker_read_unless_a_poll_landed() {
        let (mut engine, _tmp) = test_engine();
        let mut start = sample_project("p1", "/srv/repo");
        start.current_branch = "main".to_string();
        engine.projects.push(start);
        let mut built = engine.projects.clone();
        built[0].current_branch = "feature".to_string();

        engine.reloaded_projects = Some(ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(built.clone()),
        });
        let adopted = engine.take_reloaded_projects().expect("adopted");
        assert_eq!(adopted[0].current_branch, "feature");

        engine.reloaded_projects = Some(ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(built),
        });
        engine.projects[0].current_branch = "polled".to_string();
        let adopted = engine.take_reloaded_projects().expect("adopted");
        assert_eq!(adopted[0].current_branch, "polled");
    }

    /// A project reorder during a reload waits for it, like every other
    /// project change.
    #[test]
    fn a_project_reorder_defers_while_reloading() {
        assert!(Engine::is_config_mutating(&Command::ReorderProjects {
            project_ids: Vec::new(),
        }));
    }

    #[test]
    fn config_mutating_commands_defer_while_reloading() {
        let (mut engine, _tmp) = test_engine();
        // Drive a REAL reload so the barrier is opened by the engine itself
        // (quiesce + `reloading`), not hand-set: a missing-quiesce or
        // wiring regression would then be visible. The surface's reload
        // posts immediately, but the engine only drains on the next
        // `process_worker_event`, so the command dispatched here still defers.
        engine.surface = Box::new(MarkerReloadSurface {
            provider: "codex".to_string(),
        });
        let reaction = engine.apply(Command::ReloadConfig).expect("reload");
        assert!(matches!(reaction, EventReaction::Nothing));
        assert!(engine.reloading, "ReloadConfig must open the barrier");
        assert!(
            engine.reload_guard.is_some(),
            "ReloadConfig must hold the writer quiesce open"
        );

        let mut env = std::collections::BTreeMap::new();
        env.insert("API".into(), "k".into());
        let reaction = engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("apply");
        // Deferred: no state change, no status.
        assert!(matches!(reaction, EventReaction::Nothing));
        assert!(!engine.config.env.contains_key("API"));
        assert_eq!(engine.deferred_commands.len(), 1);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one engine, each step asserting on the state the previous step left"
    )]
    fn config_reload_ready_drains_deferred_commands() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();
        // Baseline provider differs from the value the reload will deliver, so we
        // can prove the reloaded config actually landed (the reloaded config
        // must DIFFER from the initial one, not both be `Config::default()`).
        engine.config.defaults.provider = "claude".to_string();
        // A macro the file the reload reads no longer has.
        engine.config.macros.entries.insert(
            "old".to_string(),
            crate::config::MacroEntry {
                text: "gone after the reload".to_string(),
                surface: crate::config::MacroSurface::Both,
            },
        );
        let read_before_the_reload = crate::wire::macros_version(&engine.config.macros);

        // Drive a REAL `ReloadConfig`: the engine opens the barrier and the
        // surface posts a `ConfigReloadReady` carrying the codex-marked config.
        engine.surface = Box::new(MarkerReloadSurface {
            provider: "codex".to_string(),
        });
        engine.apply(Command::ReloadConfig).expect("reload");
        assert!(engine.reloading);

        // Defer a PersistGlobalEnv during the in-flight reload.
        let mut env = std::collections::BTreeMap::new();
        env.insert("API".into(), "k".into());
        engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("apply");
        assert_eq!(engine.deferred_commands.len(), 1);
        // A one-macro change and a whole-list save read before the reload are
        // deferred too. Each runs against the config the reload brought: the
        // one macro joins it, and the whole-list save, based on a list that
        // has changed since, is refused.
        engine
            .apply_wire(crate::wire::WireCommand::SetMacro {
                name: "b".to_string(),
                text: "added during the reload".to_string(),
                surface: "both".to_string(),
            })
            .expect("deferred");
        engine
            .apply_wire(crate::wire::WireCommand::UpdateMacros {
                entries: vec![crate::wire::WireMacroEntry {
                    name: "x".to_string(),
                    text: "a stale whole list".to_string(),
                    surface: "both".to_string(),
                }],
                version: Some(read_before_the_reload),
            })
            .expect("deferred");
        assert_eq!(engine.deferred_commands.len(), 3);
        // A project removal a client with no connection here asked for, with
        // nobody attached. By the time it runs the terminal UI draws one of the
        // project's agents, so it is judged as that client's change and
        // refused, not let through as the terminal UI's own.
        engine
            .projects
            .push(crate::engine::test_support::sample_project(
                "p-held",
                "/tmp/p-held",
            ));
        let held = crate::engine::test_support::sample_session("s-held", "p-held", "held");
        engine.session_store.upsert_session(&held).unwrap();
        engine.sessions.push(held);
        engine.dispatch_policy = Some(crate::attachments::Policy::default());
        engine
            .apply(Command::RemoveProject {
                project_id: "p-held".to_string(),
                project_name: "p-held".to_string(),
            })
            .expect("deferred");
        engine.dispatch_policy = None;
        assert_eq!(engine.deferred_commands.len(), 4);
        engine.attachments.register(
            crate::attachments::TERMINAL_UI_CONNECTION,
            crate::attachments::ConnectionFacts {
                surface: crate::attachments::Surface::TerminalUi,
                device: None,
                address: None,
                verified: true,
                events: false,
                browser: None,
            },
            None,
        );
        engine.attachments.set_terminal_ui(
            vec![crate::attachments::Target {
                kind: crate::attachments::TargetKind::Tab,
                id: "s-held-slot".to_string(),
                agent: Some("s-held".to_string()),
            }],
            None,
        );

        // The surface already posted the completion; drain it through the real
        // worker-event path so the barrier closes and the deferred command drains.
        let event = next_reload_event(&mut engine);
        let reaction = engine.process_worker_event(event);

        // Deferral folds the reload + the deferred save into one Multi.
        assert!(matches!(reaction, EventReaction::Multi(_)));
        assert!(
            crate::wire::wire_statuses_from_reaction(&reaction)
                .iter()
                .any(|status| status.message.contains("Someone else is using this")),
            "the deferred removal was judged as the client that asked for it"
        );
        assert!(!engine.reloading);
        assert!(engine.reload_guard.is_none(), "barrier must be released");
        assert!(engine.deferred_commands.is_empty());

        // As with a reload that defers nothing, the engine hands the reloaded
        // config to the surface and keeps its own until the surface applies it,
        // so the surface can compare the config before the reload with the one
        // after it.
        assert_eq!(
            engine.config.defaults.provider, "claude",
            "the surface still sees the config from before the reload"
        );

        // The deferred env change survives IN MEMORY after the reload.
        // Simulate the surface re-applying the reaction it was handed: the
        // reaction must carry the env, not the BARE reloaded config, or
        // re-applying would wipe the env back out of memory.
        let EventReaction::Multi(reactions) = reaction else {
            panic!("expected Multi");
        };
        let surfaced_config = reactions
            .into_iter()
            .find_map(|r| match r {
                EventReaction::ApplyReloadedConfig(cfg) => Some(*cfg),
                _ => None,
            })
            .expect("Multi must carry an ApplyReloadedConfig for the surface");
        engine
            .apply_reloaded_config(surfaced_config)
            .expect("surface re-apply");
        assert_eq!(
            engine.config.env.get("API").map(String::as_str),
            Some("k"),
            "the deferred env change must survive the surface's re-apply (F1)"
        );
        // …and the reloaded provider must still be present after that re-apply.
        assert_eq!(engine.config.defaults.provider, "codex");
        let macros: Vec<&String> = engine.config.macros.entries.keys().collect();
        assert_eq!(
            macros,
            vec!["b"],
            "the one macro joined the reloaded list, and the stale save changed nothing"
        );

        // The deferred env save also landed on disk (the LAST write wins).
        engine.config_writer.flush();
        assert!(
            std::fs::read_to_string(&engine.paths.config_path)
                .unwrap()
                .contains("API = \"k\"")
        );

        // A change a client follows that is deferred by a reload is not over
        // when it is deferred: its record stays open until the drain runs it,
        // and then ends on what that run did.
        engine
            .apply(Command::PersistProject {
                action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                    project: crate::engine::test_support::sample_project("p9", "/tmp/p9"),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("register the project the reload keeps");
        engine.config_writer.flush();
        engine.apply(Command::ReloadConfig).expect("second reload");
        assert!(engine.reloading);
        let outcome = engine
            .apply_wire_operation(
                crate::wire::WireCommand::RemoveProject {
                    project_id: "p9".to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("the removal is accepted and deferred");
        let id = outcome.operation_id.expect("an operation id");
        let now = std::time::Instant::now;
        assert_eq!(
            engine.operations.view(&id, now()).unwrap().state,
            crate::operations::OperationState::Running,
            "a deferred change has not happened yet"
        );
        let event = next_reload_event(&mut engine);
        let _ = engine.process_worker_event(event);
        let record = engine.operations.view(&id, now()).unwrap();
        assert_eq!(record.state, crate::operations::OperationState::Succeeded);
        assert_eq!(record.removed, vec!["p9".to_string()]);
        assert!(
            record.message.starts_with("Removed project "),
            "{}",
            record.message
        );

        // Held back again because the drain started a reload ahead of it, the
        // change has still not happened, and its record stays open until the
        // drain after that runs it.
        engine
            .apply(Command::PersistProject {
                action: Box::new(crate::worker::ProjectPersistenceAction::Add {
                    project: crate::engine::test_support::sample_project("p10", "/tmp/p10"),
                    status_message: "added".to_string().into(),
                }),
                status_op_id: None,
            })
            .expect("register the project");
        engine.config_writer.flush();
        engine.apply(Command::ReloadConfig).expect("a reload");
        engine
            .apply(Command::ReloadConfig)
            .expect("a follow-up reload, queued");
        let id = engine
            .apply_wire_operation(
                crate::wire::WireCommand::RemoveProject {
                    project_id: "p10".to_string(),
                },
                crate::operations::OperationKind::ProjectRemove,
            )
            .expect("the removal is accepted and deferred")
            .operation_id
            .expect("an operation id");
        let through_next_reload = |engine: &mut Engine| {
            let event = next_reload_event(engine);
            let _ = engine.process_worker_event(event);
        };
        through_next_reload(&mut engine);
        assert!(engine.reloading, "the follow-up reload is running");
        assert_eq!(
            engine.operations.view(&id, now()).unwrap().state,
            crate::operations::OperationState::Running,
            "a change held back again has not happened yet"
        );
        through_next_reload(&mut engine);
        let record = engine.operations.view(&id, now()).unwrap();
        assert_eq!(record.state, crate::operations::OperationState::Succeeded);
        assert_eq!(record.removed, vec!["p10".to_string()]);
    }

    /// A test `ConfigSurface` whose `reload` reports a validation FAILURE (posts an
    /// `Err` completion) through `ReloadCompletionGuard`.
    struct FailingReloadSurface;

    impl crate::engine::ConfigSurface for FailingReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(
            &self,
            _paths: DuxPaths,
            worker_tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
        ) {
            crate::engine::ReloadCompletionGuard::new(worker_tx)
                .complete(Err("invalid config".to_string()));
        }

        fn recover_render(&self, config: &Config) -> String {
            crate::config_write::render_config_plain(config)
        }
    }

    #[test]
    fn failed_reload_still_drains_deferred_and_surfaces_the_failure() {
        // The failure-with-deferral ordering: when a reload FAILS while
        // commands were deferred, the deferred commands must still be applied
        // against the unchanged (current) config rather than dropped, AND the
        // reload-failed reaction must be the LAST element so its error wins the
        // surface's status line over the deferred save's success message.
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FailingReloadSurface);

        engine.apply(Command::ReloadConfig).expect("reload");
        assert!(engine.reloading);

        let mut env = std::collections::BTreeMap::new();
        env.insert("API".into(), "k".into());
        engine
            .apply(Command::PersistGlobalEnv { env })
            .expect("apply");
        assert_eq!(engine.deferred_commands.len(), 1);

        let event = next_reload_event(&mut engine);
        let reaction = engine.process_worker_event(event);

        // Barrier closed, deferred drained.
        assert!(!engine.reloading);
        assert!(engine.reload_guard.is_none());
        assert!(engine.deferred_commands.is_empty());

        // The deferred env command was applied against the still-current config
        // (NOT dropped) and persisted.
        assert_eq!(engine.config.env.get("API").map(String::as_str), Some("k"));
        engine.config_writer.flush();
        assert!(
            std::fs::read_to_string(&engine.paths.config_path)
                .unwrap()
                .contains("API = \"k\"")
        );

        // The Multi carries no ApplyReloadedConfig (the reload failed), and the
        // LAST reaction is the reload-failed modal so its error survives.
        let EventReaction::Multi(reactions) = reaction else {
            panic!("expected Multi");
        };
        assert!(
            !reactions
                .iter()
                .any(|r| matches!(r, EventReaction::ApplyReloadedConfig(_))),
            "a failed reload must not surface an ApplyReloadedConfig"
        );
        assert!(
            matches!(
                reactions.last(),
                Some(EventReaction::OpenConfigReloadFailedModal(_))
            ),
            "the reload-failed reaction must be LAST so its error wins the status line"
        );
    }

    /// A test `ConfigSurface` whose `reload` does NOTHING (never posts a
    /// completion), leaving the engine's reload barrier open. Lets a test observe
    /// the in-flight state and exercise the reentrancy/recover-during-reload
    /// rejections without a worker race.
    struct StuckReloadSurface;

    impl crate::engine::ConfigSurface for StuckReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(
            &self,
            _paths: DuxPaths,
            _worker_tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
        ) {
        }

        fn recover_render(&self, config: &Config) -> String {
            crate::config_write::render_config_plain(config)
        }
    }

    /// Reordering macros by drag saves the new order: a pure reorder is a
    /// change even though no macro's own text changed.
    #[test]
    fn reordering_macros_reaches_the_file() {
        let (mut engine, _tmp) = test_engine();
        std::fs::write(
            &engine.paths.config_path,
            "[macros]\na = { text = \"a\", surface = \"agent\" }\nb = { text = \"b\", surface = \"agent\" }\nc = { text = \"c\", surface = \"agent\" }\n",
        )
        .expect("seed");
        engine.config = crate::config::load_config(&engine.paths).expect("load");
        engine.retune_after_config_swap();
        let mut macros = engine.config.macros.clone();
        macros.entries.move_index(2, 0);
        engine
            .apply(Command::UpdateMacros { macros })
            .expect("update macros");
        engine.config_writer.flush();
        let parsed: Config =
            toml::from_str(&std::fs::read_to_string(&engine.paths.config_path).unwrap()).unwrap();
        let order: Vec<&str> = parsed.macros.entries.keys().map(String::as_str).collect();
        assert_eq!(order, ["c", "a", "b"]);
    }

    #[test]
    fn reentrant_reload_is_rejected_and_keeps_the_first_barrier() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(StuckReloadSurface);

        engine.apply(Command::ReloadConfig).expect("first reload");
        assert!(engine.reloading);
        assert!(engine.reload_guard.is_some());

        // A second reload while one is in flight is queued, never run at once: it must NOT
        // drop the live guard or spawn a second worker.
        let reaction = engine.apply(Command::ReloadConfig).expect("second reload");
        match reaction {
            EventReaction::Status(update) => {
                assert!(
                    update.message.contains("already running"),
                    "got: {}",
                    update.message
                );
            }
            _ => panic!("expected an 'already running' status"),
        }
        // The first barrier is intact.
        assert!(engine.reloading);
        assert!(engine.reload_guard.is_some());
    }

    #[test]
    fn recover_config_is_rejected_during_a_reload() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(StuckReloadSurface);

        engine.apply(Command::ReloadConfig).expect("reload");
        assert!(engine.reloading);

        // Recovery during an open reload would, on its own quiesce-guard drop,
        // resume the writer while the reload still holds it. It must be refused
        // instead, and the reload barrier must stay open.
        let reaction = engine.apply(Command::RecoverConfig).expect("recover");
        match reaction {
            EventReaction::Status(update) => {
                assert!(
                    update.message.contains("reload is in progress"),
                    "got: {}",
                    update.message
                );
            }
            _ => panic!("expected a 'reload is in progress' status"),
        }
        assert!(engine.reloading, "the reload barrier must remain open");
        assert!(engine.reload_guard.is_some());
    }

    #[test]
    fn reload_worker_panic_still_closes_the_barrier() {
        // The reload completion guard guarantees a `ConfigReloadReady` is
        // posted even when the reload worker drops without calling `complete`.
        // Build the guard and drop it without completing (the panic/early-return
        // shape): it must post an Err completion.
        let (mut engine, _tmp) = test_engine();
        engine.apply(Command::ReloadConfig).expect("reload");
        assert!(engine.reloading);
        // Drain the NoopConfigSurface's completion that ReloadConfig already
        // posted so the channel is clean, then simulate a DIFFERENT worker that
        // dies: a guard that drops without completing.
        let _ = next_reload_event(&mut engine);

        drop(crate::engine::ReloadCompletionGuard::new(
            engine.worker_tx.clone(),
        ));
        let event = next_reload_event(&mut engine);
        let reaction = engine.process_worker_event(event);
        // The Err completion opens the reload-failed modal and closes the barrier.
        assert!(matches!(
            reaction,
            EventReaction::OpenConfigReloadFailedModal(_)
        ));
        assert!(
            !engine.reloading,
            "the barrier must close on the Err completion"
        );
        assert!(engine.reload_guard.is_none());
    }

    // -- Global worker spawn idempotence (lifecycle flip: the flipped engine
    //    arrives with these workers already running, and the other surface
    //    re-calls the spawn helpers, so a second call must NOT start a second
    //    concurrent poller). The guard flag is the observable: a long-lived
    //    poller sleeps before posting events, so counting events would be slow
    //    and flaky; the flag flips false->true on the first real spawn and a
    //    blocked second call leaves it unchanged.

    // -- Changed-files refresh coalescing. The queue is a pure state machine so
    //    the "rapid selection moves must not spawn a thread each" contract can
    //    be pinned without racing real threads.

    #[test]
    fn changed_files_queue_spawns_one_reader_and_keeps_the_newest_request() {
        let mut queue = ChangedFilesRefreshQueue::default();
        assert!(
            queue.request(PathBuf::from("/a")),
            "the first request has to start the reader"
        );
        assert!(
            !queue.request(PathBuf::from("/b")),
            "a reader is already running, so no second thread"
        );
        assert!(
            !queue.request(PathBuf::from("/c")),
            "still no second thread however fast the requests arrive"
        );
        assert_eq!(
            queue.next_request(),
            Some(PathBuf::from("/c")),
            "the newest worktree wins: /a and /b were superseded before the reader looked"
        );
        assert_eq!(queue.next_request(), None, "one sweep for three keypresses");
        assert!(
            queue.request(PathBuf::from("/d")),
            "the reader exited, so the next request spawns a fresh one"
        );
    }

    #[test]
    fn changed_files_queue_abandon_releases_the_reader_slot() {
        let mut queue = ChangedFilesRefreshQueue::default();
        assert!(queue.request(PathBuf::from("/a")));
        queue.abandon();
        assert!(
            queue.request(PathBuf::from("/b")),
            "a spawn that never happened must not block every later refresh"
        );
    }

    #[test]
    fn changed_files_refresh_queues_behind_a_running_reader() {
        let (engine, _tmp) = test_engine();
        // Stand in for a reader that is mid-sweep. Nothing can spawn while this
        // is set, so the absence of an event below is a fact rather than a
        // race: no thread exists to send one.
        assert!(
            lock_changed_files_queue(&engine.changed_files_refresh)
                .request(PathBuf::from("/reading"))
        );
        engine.spawn_changed_files_refresh(PathBuf::from("/queued"));
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "no second reader, so no second answer"
        );
        assert_eq!(
            lock_changed_files_queue(&engine.changed_files_refresh).next_request(),
            Some(PathBuf::from("/queued")),
            "the request is queued for the running reader to pick up"
        );
    }

    #[test]
    fn the_changed_files_poller_paces_itself_against_the_last_sweep() {
        let fast = Duration::from_secs(2);
        assert_eq!(
            changed_files_poll_delay(fast, Duration::from_millis(40)),
            fast,
            "a repository that answers quickly keeps the plain interval"
        );
        assert_eq!(
            changed_files_poll_delay(fast, Duration::ZERO),
            fast,
            "the first wait, before any sweep has been measured"
        );
        assert_eq!(
            changed_files_poll_delay(fast, Duration::from_secs(8)),
            Duration::from_secs(8),
            "a sweep slower than the interval buys itself an equal rest"
        );
        assert_eq!(
            changed_files_poll_delay(Duration::from_secs(10), Duration::from_secs(4)),
            Duration::from_secs(10),
            "the idle interval still wins when it is the longer of the two"
        );
        assert_eq!(
            changed_files_poll_delay(fast, Duration::from_secs(600)),
            CHANGED_FILES_POLL_MAX_DELAY,
            "one pathological sweep must not park the panel for ten minutes"
        );
    }

    #[test]
    fn changed_files_poller_spawns_once() {
        let (engine, _tmp) = test_engine();
        assert!(
            !engine.changed_files_poller_started.load(Ordering::Relaxed),
            "guard starts false"
        );
        engine.spawn_changed_files_poller();
        assert!(
            engine.changed_files_poller_started.load(Ordering::Relaxed),
            "first spawn flips the guard"
        );
        // A second call must be a no-op (the flip re-invokes this on a live
        // engine). The guard stays set and no second poller is created.
        engine.spawn_changed_files_poller();
        assert!(
            engine.changed_files_poller_started.load(Ordering::Relaxed),
            "second call stays guarded, no second poller"
        );
    }

    #[test]
    fn branch_sync_worker_spawns_once() {
        let (mut engine, _tmp) = test_engine();
        // Ensure the poller is enabled so the guard path is exercised.
        engine.config.ui.branch_sync_interval = 30;
        assert!(!engine.branch_sync_worker_started.load(Ordering::Relaxed));
        engine.spawn_branch_sync_worker();
        assert!(
            engine.branch_sync_worker_started.load(Ordering::Relaxed),
            "first spawn flips the guard"
        );
        engine.spawn_branch_sync_worker();
        assert!(
            engine.branch_sync_worker_started.load(Ordering::Relaxed),
            "second call stays guarded, no second poller"
        );
    }

    #[test]
    fn a_config_reload_adopts_a_new_logging_level() {
        let _guard = crate::logger::level_test_guard();
        crate::logger::set_level("info");
        let (mut engine, _tmp) = test_engine();

        let mut config = engine.config.clone();
        config.logging.level = "debug".to_string();
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");

        assert_eq!(crate::logger::current_level(), "debug");
        crate::logger::set_level("info");
    }

    /// The rotation settings ride the same reload the level does, and reach the
    /// cell the real logger reads on every line. Held under the level guard,
    /// which is what serializes every test that moves process-global logger
    /// state.
    #[test]
    fn a_config_reload_adopts_new_log_rotation_settings() {
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();

        let mut config = engine.config.clone();
        config.logging.max_bytes = 4321;
        config.logging.keep = 7;
        config.logging.compress = false;
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");

        assert_eq!(crate::logger::rotation_for_test(), (4321, 7, false));

        let mut restored = engine.config.clone();
        restored.logging = crate::config::LoggingConfig::default();
        engine
            .apply_reloaded_config(restored)
            .expect("reload applies");
    }

    /// A `keep` past the ceiling is clamped on the way in, so an absurd config
    /// value cannot make every line pay for a thousand renames.
    #[test]
    fn a_config_reload_clamps_an_absurd_keep() {
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();

        let mut config = engine.config.clone();
        config.logging.keep = 100_000;
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");

        assert_eq!(
            crate::logger::rotation_for_test().1,
            crate::config::MAX_LOG_KEEP
        );

        let mut restored = engine.config.clone();
        restored.logging = crate::config::LoggingConfig::default();
        engine
            .apply_reloaded_config(restored)
            .expect("reload applies");
    }

    #[test]
    fn branch_sync_wait_treats_zero_as_an_idle_nap_rather_than_an_exit() {
        // `0` inside the loop must never end the thread: the guard means "a
        // thread is live", and a later retune to N is picked up by this loop.
        assert_eq!(branch_sync_nap_secs(0), BRANCH_SYNC_IDLE_NAP_SECS);
        assert!(!branch_sync_should_poll(0));
        assert_eq!(branch_sync_nap_secs(7), 7);
        assert!(branch_sync_should_poll(7));
    }

    #[test]
    fn a_config_reload_retunes_the_live_branch_sync_interval() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.branch_sync_interval = 30;
        engine.spawn_branch_sync_worker();
        assert_eq!(engine.branch_sync_interval_secs.load(Ordering::Relaxed), 30);

        let mut config = engine.config.clone();
        config.ui.branch_sync_interval = 45;
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");
        assert_eq!(engine.branch_sync_interval_secs.load(Ordering::Relaxed), 45);
    }

    #[test]
    fn a_config_reload_that_turns_branch_sync_on_from_zero_starts_the_worker() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.branch_sync_interval = 0;
        engine.spawn_branch_sync_worker();
        assert!(!engine.branch_sync_worker_started.load(Ordering::Relaxed));

        let mut config = engine.config.clone();
        config.ui.branch_sync_interval = 5;
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");
        assert!(
            engine.branch_sync_worker_started.load(Ordering::Relaxed),
            "turning the poller on needs no restart",
        );
        assert_eq!(engine.branch_sync_interval_secs.load(Ordering::Relaxed), 5);
    }

    /// A branch the worktree visited and left between two branch checks never
    /// changes the branch name the poller compares; the pass still records
    /// it from the HEAD reflog, and once recorded a pass reads only what came
    /// after.
    #[test]
    fn a_branch_sync_pass_records_a_branch_only_the_reflog_shows() {
        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = crate::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&repo, &["init", "--initial-branch=main"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@e",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        let worktree = tmp.path().join("wt");
        git(
            &repo,
            &["worktree", "add", "-b", "feat", worktree.to_str().unwrap()],
        );
        let mut session = sample_session("s1", "p1", "feat");
        session.created_at = chrono::Utc::now() - chrono::Duration::hours(1);
        session.workspace.as_managed_mut().unwrap().worktree_path =
            worktree.to_string_lossy().to_string();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session.clone());
        git(&worktree, &["switch", "-c", "visited"]);
        git(&worktree, &["switch", "feat"]);

        let entry = BranchSyncEntry {
            session_id: "s1".to_string(),
            worktree_path: worktree.to_string_lossy().to_string(),
            branch_name: "feat".to_string(),
            created_at: session.created_at,
            unidentified_birth: None,
            recorded_tips: Vec::new(),
        };
        let mut cursors = HashMap::new();
        let mut unprovable = HashSet::new();
        let rescan = Mutex::new(HashSet::new());
        let update = branch_sync_update(&entry, "feat", &mut cursors, &mut unprovable, &rescan)
            .expect("the pass saw the visit");
        assert_eq!(update.moved_to, None, "the branch name did not change");
        engine.process_worker_event(WorkerEvent::BranchSyncReady(vec![update]));
        let names: Vec<String> = engine
            .session_store
            .load_branch_history("s1")
            .unwrap()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert!(names.contains(&"visited".to_string()), "{names:?}");
        assert_eq!(
            branch_sync_update(&entry, "feat", &mut cursors, &mut unprovable, &rescan),
            None,
            "nothing new since the last pass"
        );
    }

    /// A sighting of a name recorded with no identity moves its recorded tip
    /// only to a descendant of it: a branch that does not descend from where
    /// the agent left it is never written over that record.
    #[test]
    fn a_sighting_off_the_recorded_tip_does_not_move_it() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = crate::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&repo, &["init", "--initial-branch=main"]);
        let commit = |message: &str| {
            git(
                &repo,
                &[
                    "-c",
                    "user.email=t@e",
                    "-c",
                    "user.name=t",
                    "commit",
                    "--allow-empty",
                    "-m",
                    message,
                ],
            );
        };
        commit("base");
        commit("recorded");
        let recorded = git(&repo, &["rev-parse", "HEAD"]);
        let worktree = tmp.path().join("wt");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat",
                worktree.to_str().unwrap(),
                "HEAD~1",
            ],
        );
        git(&worktree, &["switch", "-c", "spike"]);
        git(&worktree, &["switch", "feat"]);
        let entry = BranchSyncEntry {
            session_id: "s1".to_string(),
            worktree_path: worktree.to_string_lossy().to_string(),
            branch_name: "feat".to_string(),
            created_at: chrono::Utc::now() - chrono::Duration::hours(1),
            unidentified_birth: None,
            recorded_tips: vec![("spike".to_string(), recorded)],
        };
        let update = branch_sync_update(
            &entry,
            "feat",
            &mut HashMap::new(),
            &mut HashSet::new(),
            &Mutex::new(HashSet::new()),
        )
        .expect("the pass saw spike");
        let spike = update
            .seen
            .iter()
            .find(|seen| seen.name == "spike")
            .expect("spike seen");
        assert_eq!(
            spike.tip, None,
            "spike does not descend from the recorded tip"
        );
    }

    /// The running loop re-reads the shared interval on every wait slice, so a
    /// retune reaches a thread that is already napping on the old value.
    #[test]
    fn the_running_branch_sync_loop_adopts_a_retuned_interval() {
        let (mut engine, tmp) = test_engine();
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        engine.worker_tx = worker_tx;
        // A short slice keeps the retune observable without a long wait; the
        // shipped granularity is BRANCH_SYNC_SLICE_MS.
        engine.branch_sync_wait.slice_ms.store(5, Ordering::Relaxed);

        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        crate::git::init_repo(&worktree).expect("init repo");
        let actual = crate::git::current_branch(&worktree).expect("a branch");
        engine
            .branch_sync_sessions
            .lock()
            .expect("branch sync sessions")
            .push(BranchSyncEntry {
                created_at: chrono::Utc::now(),
                unidentified_birth: None,
                recorded_tips: Vec::new(),
                session_id: "session-1".to_string(),
                worktree_path: worktree.to_string_lossy().to_string(),
                branch_name: format!("{actual}-stale"),
            });

        // An hour, so nothing polls unless the loop notices the retune.
        engine.config.ui.branch_sync_interval = 3600;
        engine.spawn_branch_sync_worker();
        // Retune only once the loop is provably waiting on the hour, so a pass
        // cannot come from the thread reading the new value on its way in.
        let deadline = Instant::now() + Duration::from_secs(30);
        while engine
            .branch_sync_wait
            .waits_started
            .load(Ordering::Relaxed)
            == 0
        {
            assert!(Instant::now() < deadline, "the branch-sync loop never woke");
            thread::sleep(Duration::from_millis(1));
        }
        engine.branch_sync_interval_secs.store(1, Ordering::Relaxed);

        let event = worker_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the retuned interval produces a branch sync");
        assert!(matches!(event, WorkerEvent::BranchSyncReady(_)));
    }

    /// git falling over in one worktree for a whole streak is said out loud,
    /// without git's own text, and the read working again takes the warning
    /// down quietly on the key it stands on.
    ///
    /// Driven against a real directory that is not a repository and then made
    /// into one, because the streak counting lives inside the loop and only a
    /// real sequence of cycles exercises the crossing and the withdrawal
    /// together.
    #[test]
    fn a_branch_read_that_stays_broken_warns_and_working_again_withdraws_it_quietly() {
        let (mut engine, tmp) = test_engine();
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        engine.worker_tx = worker_tx;
        engine.branch_sync_wait.slice_ms.store(5, Ordering::Relaxed);

        // A directory that exists but holds no repository: git answers with an
        // error every cycle, which is the failure the streak counts, and the
        // missing-directory report stays out of it.
        let worktree = tmp.path().join("not-a-repo");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        let worktree_path = worktree.to_string_lossy().to_string();
        engine
            .branch_sync_sessions
            .lock()
            .expect("branch sync sessions")
            .push(BranchSyncEntry {
                created_at: chrono::Utc::now(),
                unidentified_birth: None,
                recorded_tips: Vec::new(),
                session_id: "session-1".to_string(),
                worktree_path: worktree_path.clone(),
                branch_name: "agent-branch".to_string(),
            });

        engine.config.ui.branch_sync_interval = 1;
        engine.spawn_branch_sync_worker();

        let stuck = match next_poller_notice(&worker_rx, "the streak is reported") {
            crate::poller_status::PollerNotice::Warn(stuck) => stuck,
            other @ crate::poller_status::PollerNotice::Withdraw(_) => {
                panic!("the streak warns first: {other:?}")
            }
        };
        assert_eq!(stuck.tone, crate::statusline::StatusTone::Warning);
        assert_eq!(
            stuck.key.as_deref(),
            Some(crate::poller_status::branch_sync_key(&worktree_path).as_str())
        );
        assert!(
            stuck.message.contains(&worktree_path) && stuck.message.contains("dux.log"),
            "the warning names the folder and where the details are: {}",
            stuck.message
        );
        assert!(
            !stuck.message.contains("not a git repository"),
            "git's own text stays in the log: {}",
            stuck.message
        );

        crate::git::init_repo(&worktree).expect("init repo");
        let key = crate::poller_status::branch_sync_key(&worktree_path);
        assert!(
            matches!(
                next_poller_notice(&worker_rx, "the warning is withdrawn"),
                crate::poller_status::PollerNotice::Withdraw(withdrawn) if withdrawn == key
            ),
            "nothing replaces the warning; it is taken down on its own key"
        );
    }

    /// A worktree with no branch checked out (a detached checkout, a rebase, a
    /// bisect) is an ordinary state git answers about cleanly, so branch sync
    /// never counts it toward the failure streak and never warns about it. It
    /// tells the engine once that no branch is checked out, and once that one
    /// is again, which is what the changes panel's notice follows.
    ///
    /// A second agent whose recorded branch is stale makes every pass produce
    /// an update, so the count of updates is the count of passes and the quiet
    /// is measured over more passes than the streak needs to warn.
    #[test]
    fn a_worktree_with_no_branch_checked_out_is_not_a_failed_branch_read() {
        let (mut engine, tmp) = test_engine();
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        engine.worker_tx = worker_tx;
        engine.branch_sync_wait.slice_ms.store(5, Ordering::Relaxed);

        let git = |dir: &Path, args: &[&str]| {
            let out = crate::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        let detached = tmp.path().join("detached");
        std::fs::create_dir_all(&detached).expect("detached dir");
        git(&detached, &["init", "--initial-branch=main"]);
        git(
            &detached,
            &[
                "-c",
                "user.email=t@e",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-m",
                "i",
            ],
        );
        git(&detached, &["checkout", "--detach"]);
        let pacer = tmp.path().join("pacer");
        std::fs::create_dir_all(&pacer).expect("pacer dir");
        git(&pacer, &["init", "--initial-branch=main"]);

        let entry = |session_id: &str, worktree: &Path, branch_name: &str| BranchSyncEntry {
            created_at: chrono::Utc::now(),
            unidentified_birth: None,
            recorded_tips: Vec::new(),
            session_id: session_id.to_string(),
            worktree_path: worktree.to_string_lossy().to_string(),
            branch_name: branch_name.to_string(),
        };
        engine
            .branch_sync_sessions
            .lock()
            .expect("branch sync sessions")
            .extend([
                entry("detached", &detached, "agent-branch"),
                entry("pacer", &pacer, "a-branch-it-is-not-on"),
            ]);

        engine.config.ui.branch_sync_interval = 1;
        engine.spawn_branch_sync_worker();

        let passes = crate::poller_status::WARN_AFTER_FAILURES + 2;
        assert_eq!(
            branch_checkout_changes(&worker_rx, passes, crate::worker::BranchCheckout::NoBranch),
            vec![(
                "detached".to_string(),
                crate::worker::BranchCheckout::NoBranch
            )],
            "said once, about the detached agent only"
        );
        git(&detached, &["switch", "main"]);
        // One pass may already have been under way before the switch.
        assert_eq!(
            branch_checkout_changes(&worker_rx, passes, crate::worker::BranchCheckout::OnBranch),
            vec![(
                "detached".to_string(),
                crate::worker::BranchCheckout::OnBranch
            )],
            "a branch checked out again is said once too"
        );
    }

    /// Every `BranchCheckoutChanged` branch sync sends over `passes` more
    /// sweeps of the detached-agent test, failing on any poller warning. While
    /// that agent's worktree is still in `NoBranch`, it must also move nowhere.
    fn branch_checkout_changes(
        rx: &std::sync::mpsc::Receiver<WorkerEvent>,
        passes: u32,
        detached_agent: crate::worker::BranchCheckout,
    ) -> Vec<(String, crate::worker::BranchCheckout)> {
        let mut changes = Vec::new();
        let mut seen = 0;
        let deadline = Instant::now() + Duration::from_secs(60);
        while seen < passes {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .expect("branch sync kept sweeping");
            match rx
                .recv_timeout(remaining)
                .expect("branch sync kept sweeping")
            {
                WorkerEvent::BranchSyncReady(updates) => {
                    assert!(
                        detached_agent == crate::worker::BranchCheckout::OnBranch
                            || updates.iter().all(|update| update.session_id == "pacer"),
                        "the agent with no branch checked out moved nowhere: {updates:?}"
                    );
                    seen += 1;
                }
                WorkerEvent::PollerStatus(status) => {
                    panic!("no branch checked out is not a failure: {}", status.message)
                }
                WorkerEvent::BranchCheckoutChanged {
                    session_id,
                    checkout,
                } => changes.push((session_id, checkout)),
                _ => {}
            }
        }
        changes
    }

    /// The engine keeps branch sync's answer for the agent's view model, and a
    /// gone working copy's own notice takes precedence over it.
    #[test]
    fn no_branch_checked_out_reaches_the_agents_workspace_view() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let view_says = |engine: &Engine| {
            let session = engine.session_view("s1").expect("s1");
            match session.workspace {
                crate::viewmodel::AgentWorkspaceView::Managed {
                    no_branch_checked_out,
                    branch_name,
                    ..
                } => (no_branch_checked_out, branch_name),
                crate::viewmodel::AgentWorkspaceView::Folder { .. } => panic!("managed"),
            }
        };
        assert_eq!(view_says(&engine), (false, "feat".to_string()));

        engine.process_worker_event(WorkerEvent::BranchCheckoutChanged {
            session_id: "s1".to_string(),
            checkout: crate::worker::BranchCheckout::NoBranch,
        });
        assert_eq!(
            view_says(&engine),
            (true, "feat".to_string()),
            "the last branch stays on screen beside the notice"
        );

        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);
        assert!(
            !view_says(&engine).0,
            "a gone working copy says that instead"
        );
        engine.folder_repo_statuses.remove("s1");

        engine.process_worker_event(WorkerEvent::BranchCheckoutChanged {
            session_id: "s1".to_string(),
            checkout: crate::worker::BranchCheckout::OnBranch,
        });
        assert!(!view_says(&engine).0);

        engine.process_worker_event(WorkerEvent::BranchCheckoutChanged {
            session_id: "gone".to_string(),
            checkout: crate::worker::BranchCheckout::NoBranch,
        });
        assert!(
            engine.no_branch_checked_out.is_empty(),
            "nothing is kept for an agent that is not there"
        );
    }

    /// The next poller warning or withdrawal on the lane, skipping the sweeps'
    /// own events.
    fn next_poller_notice(
        rx: &std::sync::mpsc::Receiver<WorkerEvent>,
        what: &str,
    ) -> crate::poller_status::PollerNotice {
        let deadline = Instant::now() + Duration::from_secs(60);
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(remaining) {
                Ok(WorkerEvent::PollerStatus(status)) => {
                    return crate::poller_status::PollerNotice::Warn(status);
                }
                Ok(WorkerEvent::PollerStatusWithdrawn(key)) => {
                    return crate::poller_status::PollerNotice::Withdraw(key);
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        panic!("{what}");
    }

    /// A reload to `0` stops the sweeps without stopping the thread: the loop
    /// naps instead, so a later retune back to N is picked up by this same loop
    /// and `branch_sync_worker_started` keeps meaning "a thread is live".
    #[test]
    fn a_reload_to_zero_stops_the_running_branch_sync_loop_from_polling() {
        // Held because the reload stores this config's `logging.level` into the
        // process-wide threshold another test may be asserting on.
        let _guard = crate::logger::level_test_guard();
        let (mut engine, tmp) = test_engine();
        let (worker_tx, worker_rx) = std::sync::mpsc::channel();
        engine.worker_tx = worker_tx;
        engine.branch_sync_wait.slice_ms.store(5, Ordering::Relaxed);

        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).expect("worktree dir");
        crate::git::init_repo(&worktree).expect("init repo");
        let actual = crate::git::current_branch(&worktree).expect("a branch");
        // A real session, because the reload rebuilds the enrolment list from
        // `engine.sessions`: an entry pushed by hand would be swept away and the
        // quiet below would prove nothing.
        let mut session = sample_session("session-1", "project-1", &format!("{actual}-stale"));
        if let crate::model::AgentWorkspace::Managed(managed) = &mut session.workspace {
            managed.worktree_path = worktree.to_string_lossy().to_string();
        }
        engine.sessions.push(session);
        engine.update_branch_sync_sessions();

        // One second, so the loop sweeps often enough for the quiet window below
        // to be evidence rather than coincidence.
        engine.config.ui.branch_sync_interval = 1;
        engine.spawn_branch_sync_worker();
        let first = worker_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("an enabled loop sweeps");
        assert!(matches!(first, WorkerEvent::BranchSyncReady(_)));

        let waits_before = engine
            .branch_sync_wait
            .waits_started
            .load(Ordering::Relaxed);
        let mut config = engine.config.clone();
        config.ui.branch_sync_interval = 0;
        engine
            .apply_reloaded_config(config)
            .expect("reload applies");
        assert_eq!(
            engine
                .branch_sync_sessions
                .lock()
                .expect("branch sync sessions")
                .len(),
            1,
            "the agent is still enrolled, so silence is the interval and not an empty list"
        );

        // Wait for the loop to START a new wait, which is where it re-reads the
        // interval: until then the quiet below would only mean the old wait had
        // not elapsed yet.
        let deadline = Instant::now() + Duration::from_secs(30);
        while engine
            .branch_sync_wait
            .waits_started
            .load(Ordering::Relaxed)
            <= waits_before
        {
            assert!(Instant::now() < deadline, "the loop never restarted a wait");
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            engine.branch_sync_worker_started.load(Ordering::Relaxed),
            "the thread naps rather than ending, so a later retune can wake it"
        );
        // One sweep may have been queued before the retune landed.
        while worker_rx.try_recv().is_ok() {}

        // Three seconds of a one-second cadence: three sweeps, had it kept going.
        // Only branch syncs are counted; the engine's other pollers share this
        // channel and are not what this test is about.
        let quiet_until = Instant::now() + Duration::from_secs(3);
        while let Some(remaining) = quiet_until.checked_duration_since(Instant::now())
            && let Ok(event) = worker_rx.recv_timeout(remaining)
        {
            assert!(
                !matches!(event, WorkerEvent::BranchSyncReady(_)),
                "a napping loop sweeps nothing"
            );
        }
    }

    #[test]
    fn branch_sync_worker_disabled_leaves_guard_unset() {
        let (mut engine, _tmp) = test_engine();
        // `0` disables the poller; nothing is spawned, so the guard stays
        // false and a later enable+re-call would still be able to start it.
        engine.config.ui.branch_sync_interval = 0;
        engine.spawn_branch_sync_worker();
        assert!(
            !engine.branch_sync_worker_started.load(Ordering::Relaxed),
            "disabled config spawns nothing, so the guard means 'thread live' and stays false"
        );
    }

    // -- change_agent_provider ------------------------------------------------

    #[test]
    fn change_agent_provider_swaps_and_persists_when_stopped() {
        let (mut engine, _tmp) = test_engine();
        // sample_session ships with provider "claude"; swap to "codex".
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("codex"))
            .expect("swap provider");

        assert!(!outcome.running, "no PTY is running for this session");
        assert_eq!(outcome.previous.as_str(), "claude");
        // codex was never launched here, so resume is unavailable.
        assert!(!outcome.resume_available);
        assert_eq!(engine.sessions[0].provider.as_str(), "codex");
        // No pin is created when nothing is running.
        assert!(engine.running_provider_pins.is_empty());

        // Persisted: a fresh load from the same SQLite file sees the new provider.
        let reloaded = engine.session_store.load_sessions().expect("reload");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("row");
        assert_eq!(s.provider.as_str(), "codex");
    }

    #[test]
    fn change_agent_provider_reports_resume_for_previously_started_provider() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        // codex was launched here before; codex supports resume_args, so the
        // swap back should advertise resume.
        session.provider = ProviderKind::new("claude");
        session.started_providers = vec!["codex".to_string()];
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("codex"))
            .expect("swap provider");
        assert!(
            outcome.resume_available,
            "codex ran here earlier and supports resume"
        );
    }

    /// The single launch-outcome status mapper (shared by the web op resolver
    /// and the TUI's reconnect ops) maps each variant to its exact final. Before
    /// this, the TUI carried a byte-identical copy (`reconnect_final`); this pins
    /// the one core source so the wording cannot drift.
    /// Every ending of a "Change base branch", in the words both surfaces
    /// print, with its tone, its stickiness and the names it chips.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "a table of every change-base ending with its expected words, tone, stickiness and chips; the check over it is a short loop"
    )]
    fn every_change_base_final_says_what_happened_and_chips_its_names() {
        use crate::base_branch::{BaseBranchChangeFailure, BranchHolder};
        use crate::prose::ProseSegment;
        use crate::statusline::StatusTone;
        let changed = |folder_was_on_it, base| ChangeBaseOutcome::Changed {
            branch: "develop".to_string(),
            folder_was_on_it,
            base,
        };
        let refused = |failure| ChangeBaseOutcome::Refused {
            branch: "develop".to_string(),
            failure,
            repo_path: "/work/app".to_string(),
        };
        let cases = [
            (
                changed(false, ProjectBaseAdoption::Moved),
                StatusTone::Info,
                false,
                "Checked out \"develop\" for project \"app\". New worktrees branch from \
                 \"develop\" now.",
                vec!["develop", "app", "develop"],
            ),
            (
                changed(false, ProjectBaseAdoption::Unchanged),
                StatusTone::Info,
                false,
                "Checked out \"develop\" for project \"app\".",
                vec!["develop", "app"],
            ),
            (
                changed(true, ProjectBaseAdoption::Moved),
                StatusTone::Info,
                false,
                "Checked out \"develop\" for project \"app\". New worktrees branch from \
                 \"develop\" now.",
                vec!["develop", "app", "develop"],
            ),
            (
                changed(true, ProjectBaseAdoption::Unchanged),
                StatusTone::Info,
                false,
                "Project \"app\" already branches from \"develop\", and its folder is on it.",
                vec!["app", "develop"],
            ),
            (
                changed(
                    false,
                    ProjectBaseAdoption::SaveFailed {
                        previous: Some("main".to_string()),
                        reason: "disk full".to_string(),
                    },
                ),
                StatusTone::Error,
                true,
                "The folder of project \"app\" is on \"develop\", but new worktrees still branch \
                 from \"main\" because dux could not save the new base (disk full). Change the \
                 base branch again once the problem is fixed.",
                vec!["app", "develop", "main"],
            ),
            (
                refused(BaseBranchChangeFailure::FolderMissing),
                StatusTone::Error,
                false,
                "Cannot change base branch: path not found for \"app\"",
                vec!["app"],
            ),
            (
                refused(BaseBranchChangeFailure::ListFailed("broken".to_string())),
                StatusTone::Error,
                false,
                "Couldn't list the branches of project \"app\" to change its base branch: broken",
                vec!["app"],
            ),
            (
                refused(BaseBranchChangeFailure::NotListed),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": no local branch \
                 or branch on origin has that name any more. Open the branch list again and \
                 pick from what is there now.",
                vec!["app", "develop"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/work/agent"),
                    by: BranchHolder::Agent("fix-login".to_string()),
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": the worktree of \
                 agent \"fix-login\" has it checked out, and git checks a branch out in one place \
                 at a time. Pick another branch, or delete agent \"fix-login\" together with its \
                 worktree but keep its branch: in the delete dialog, tick the box that deletes \
                 the worktree and untick the one that also deletes the branch.",
                vec!["app", "develop", "fix-login", "fix-login"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/work/agent"),
                    by: BranchHolder::UnheldManagedWorktree,
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": it is checked \
                 out in the worktree at /work/agent, which no agent holds, and git checks a \
                 branch out in one place at a time. Pick another branch, or remove that worktree \
                 in the project's worktree manager but keep its branch: untick the box that \
                 also deletes the branch.",
                vec!["app", "develop", "/work/agent"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/home/me/notes"),
                    by: BranchHolder::StandaloneAgent("Notes".to_string()),
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": the folder of \
                 standalone agent \"Notes\" has it checked out, and git checks a branch out in \
                 one place at a time. Pick another branch, or switch that folder to another \
                 branch first: deleting a standalone agent leaves its folder where it is.",
                vec!["app", "develop", "Notes"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/elsewhere/wt"),
                    by: BranchHolder::OtherWorktree,
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": it is checked \
                 out in the worktree at /elsewhere/wt, which dux does not manage, and git checks \
                 a branch out in one place at a time. Pick another branch, or switch that \
                 worktree to another branch first.",
                vec!["app", "develop", "/elsewhere/wt"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/work/gone"),
                    by: BranchHolder::MissingWorktree,
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": git still counts \
                 it as checked out in the worktree at /work/gone, whose folder is gone, and git \
                 checks a branch out in one place at a time. Pick another branch, or make git \
                 forget that one worktree, keeping the branch, by running git worktree remove \
                 with that path in the project folder.",
                vec!["app", "develop", "/work/gone", "git worktree remove"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/work/locked"),
                    by: BranchHolder::UnreadableWorktree,
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": it is checked \
                 out in the worktree at /work/locked, and dux could not look at that folder to \
                 say whose it is. Pick another branch, or fix access to that folder and try \
                 again.",
                vec!["app", "develop", "/work/locked"],
            ),
            (
                refused(BaseBranchChangeFailure::Held {
                    holder: PathBuf::from("/work/shared"),
                    by: BranchHolder::SharedAgentWorktree(vec![
                        "one".to_string(),
                        "two".to_string(),
                        "three".to_string(),
                    ]),
                }),
                StatusTone::Error,
                false,
                "Can't change the base branch of project \"app\" to \"develop\": the worktree \
                 agents \"one\", \"two\" and \"three\" share has it checked out, and git checks a \
                 branch out in one place at a time. Pick another branch, or delete every one of \
                 those agents, the last of them together with the worktree but keeping its \
                 branch: in that last delete dialog, tick the box that deletes the worktree and \
                 untick the one that also deletes the branch.",
                vec!["app", "develop", "one", "two", "three"],
            ),
            (
                refused(BaseBranchChangeFailure::SwitchFailed(
                    "conflict".to_string(),
                )),
                StatusTone::Error,
                true,
                "Couldn't check out \"develop\" in /work/app. Resolve in your terminal and retry.",
                vec!["develop", "/work/app"],
            ),
        ];
        for (outcome, want_tone, want_sticky, plain, want_names) in cases {
            let Final::Message {
                tone,
                text,
                segments,
                sticky,
                ..
            } = change_base_final("app", &outcome)
            else {
                panic!("every ending says something: {plain}");
            };
            assert_eq!(text, plain);
            assert_eq!(tone, want_tone, "{plain}");
            assert_eq!(sticky, want_sticky, "{plain}");
            let names: Vec<String> = segments
                .unwrap_or_default()
                .into_iter()
                .filter_map(|segment| match segment {
                    ProseSegment::Name { name, .. } => Some(name),
                    ProseSegment::Text(_) => None,
                })
                .collect();
            assert_eq!(names, want_names, "{plain}");
        }
    }

    #[test]
    fn the_default_branch_checkout_refusals_carry_the_project_as_a_part() {
        use crate::prose::ProseSegment;
        let cases = [
            (
                project_folder_busy_message("app", ProjectFolderAction::CheckoutDefaultBranch),
                "dux is already checking out the default branch for project \"app\". Wait for \
                 it to finish; its result will say where the project's worktrees branch from.",
            ),
            (
                project_folder_busy_message("app", ProjectFolderAction::ChangeBaseBranch),
                "dux is already changing the base branch for project \"app\". Wait for it to \
                 finish; its result will say where the project's worktrees branch from.",
            ),
            (
                project_folder_busy_message("app", ProjectFolderAction::Pull),
                "dux is already pulling for project \"app\". Wait for it to finish; its result \
                 will say where the project's worktrees branch from.",
            ),
            (
                checkout_default_branch_cancelled_project_gone_message("app"),
                "Cancelled checking out the default branch for project \"app\". The project has \
                 been removed from dux since the dialog opened, so there is nothing to check out.",
            ),
            (
                checkout_default_branch_project_gone_message("app"),
                "Project \"app\" is gone, so there was no default branch to check out.",
            ),
        ];
        for (status, plain) in cases {
            assert_eq!(status.message(), plain);
            let names: Vec<&ProseSegment> = status
                .segments()
                .expect("built from parts")
                .iter()
                .filter(|segment| matches!(segment, ProseSegment::Name { .. }))
                .collect();
            assert_eq!(
                names,
                [&ProseSegment::Name {
                    name: "app".to_string(),
                    quoted: true
                }],
                "exactly the project is a name in {plain}"
            );
        }
    }

    #[test]
    fn launch_outcome_final_maps_each_variant_to_its_message() {
        assert_eq!(
            launch_outcome_final(&LaunchOutcome::Ready {
                status_message: "Resumed claude agent \"x\".".to_string().into(),
                quiet_on: crate::statusline::QuietSurfaces::LOUD,
            }),
            Final::info("Resumed claude agent \"x\".".to_string()),
        );
        assert_eq!(
            launch_outcome_final(&LaunchOutcome::ReconnectFailed {
                branch_name: "feat".to_string(),
                message: "boom".to_string(),
            }),
            Final::error(crate::status_text![
                "Reconnect failed for agent ",
                q("feat"),
                ": boom"
            ]),
        );
        let Final::Message { text, .. } = launch_outcome_final(&LaunchOutcome::ReconnectFailed {
            branch_name: "feat".to_string(),
            message: "boom".to_string(),
        }) else {
            panic!("a failed reconnect has a message");
        };
        assert_eq!(
            text, "Reconnect failed for agent \"feat\": boom",
            "the plain words are unchanged"
        );
        assert_eq!(
            launch_outcome_final(&LaunchOutcome::ForceReconnectFailed {
                branch_name: "feat".to_string(),
                message: "boom".to_string(),
            }),
            Final::error(crate::status_text![
                "Fresh restart failed for agent ",
                q("feat"),
                ": boom"
            ]),
        );
        let Final::Message { text, .. } =
            launch_outcome_final(&LaunchOutcome::ForceReconnectFailed {
                branch_name: "feat".to_string(),
                message: "boom".to_string(),
            })
        else {
            panic!("a failed fresh restart has a message");
        };
        assert_eq!(
            text, "Fresh restart failed for agent \"feat\": boom",
            "the plain words are unchanged"
        );
        assert_eq!(
            launch_outcome_final(&LaunchOutcome::Missing),
            Final::clear()
        );
    }

    /// Seeding loads the stored pull-request rows, so both startups (the TUI
    /// and `dux serve`) show persisted PR badges immediately, before any
    /// network poll.
    #[test]
    fn seeding_loads_the_stored_pull_requests() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        // The PR row has a FK to a session; seed the session first.
        engine
            .session_store
            .upsert_session(&sample_session("s1", "p1", "feat"))
            .expect("seed session");
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 42,
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                state: "OPEN".to_string(),
                title: "A PR".to_string(),
                url: "https://github.com/o/r/pull/42".to_string(),
            },
            crate::storage::SeededPr::Found,
        );

        engine.seed_pull_requests_from_store();

        let info = engine.shown_pr("s1").expect("seeded PR status");
        assert_eq!(info.number, 42);
        assert_eq!(info.state, crate::model::PrState::Open);
    }

    /// The badge shows the first pull request in the agent's order, whether
    /// the user attached it or dux found it: an attached merged one comes
    /// after a found open one.
    #[test]
    fn seeding_shows_the_first_pull_request_in_order_whether_attached_or_found() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine
            .session_store
            .upsert_session(&sample_session("s1", "p1", "feat"))
            .expect("seed session");
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 50,
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                state: "OPEN".to_string(),
                title: "Autodetected".to_string(),
                url: "https://github.com/o/r/pull/50".to_string(),
            },
            crate::storage::SeededPr::Found,
        );
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 10,
                host: "github.com".to_string(),
                owner_repo: "fork/r".to_string(),
                state: "MERGED".to_string(),
                title: "Attached".to_string(),
                url: "https://github.com/fork/r/pull/10".to_string(),
            },
            crate::storage::SeededPr::Attached,
        );

        engine.seed_pull_requests_from_store();

        assert_eq!(engine.shown_pr("s1").map(|p| p.number), Some(50));
        assert_eq!(
            engine.attached_pr("s1").map(|p| p.number),
            Some(10),
            "the attached one is loaded alongside"
        );
    }

    /// A detached session's stored `session_prs` row must not come back as a
    /// badge on the next boot. The suppression row is durable precisely so a
    /// restart is not a way to undo the user's detach by accident.
    #[test]
    fn seeding_keeps_a_detached_agents_pull_requests_out_of_sight() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine
            .session_store
            .upsert_session(&sample_session("s1", "p1", "feat"))
            .expect("seed session");
        engine
            .session_store
            .upsert_session(&sample_session("s2", "p1", "other"))
            .expect("seed session");
        for (id, number) in [("s1", 42), ("s2", 43)] {
            engine.session_store.seed_pr_for_tests(
                &crate::storage::StoredPr {
                    session_id: id.to_string(),
                    pr_number: number,
                    host: "github.com".to_string(),
                    owner_repo: "o/r".to_string(),
                    state: "OPEN".to_string(),
                    title: "A PR".to_string(),
                    url: format!("https://github.com/o/r/pull/{number}"),
                },
                crate::storage::SeededPr::Found,
            );
        }
        engine.session_store.seed_detached_for_tests("s1");

        engine.seed_pull_requests_from_store();

        assert!(
            engine.shown_pr("s1").is_none(),
            "a detached agent must come back from a restart with no badge"
        );
        assert_eq!(
            engine.shown_pr("s2").map(|p| p.number),
            Some(43),
            "an untouched agent still seeds its badge"
        );
    }

    fn pr_info(
        number: u64,
        owner_repo: &str,
        state: crate::model::PrState,
        created_day: u32,
    ) -> crate::model::PrInfo {
        use chrono::TimeZone;
        crate::model::PrInfo {
            number,
            state,
            title: format!("PR {number}"),
            host: "github.com".to_string(),
            owner_repo: owner_repo.to_string(),
            url: format!("https://github.com/{owner_repo}/pull/{number}"),
            gh_created_at: Some(
                chrono::Utc
                    .with_ymd_and_hms(2026, 1, created_day, 0, 0, 0)
                    .unwrap(),
            ),
            ..Default::default()
        }
    }

    /// A pull request dux found on `head`, opened on day `created_day`.
    fn found_pr(number: u64, created_day: u32, head: &str) -> crate::model::AgentPr {
        let mut row = crate::model::AgentPr::found(
            &pr_info(number, "o/r", crate::model::PrState::Open, created_day),
            chrono::Utc::now(),
        );
        row.head_branch = Some(head.to_string());
        row
    }

    /// A pull request the user attached from `owner_repo`.
    fn attached_only_pr(number: u64, owner_repo: &str, head: &str) -> crate::model::AgentPr {
        let mut row = crate::model::AgentPr::found(
            &pr_info(number, owner_repo, crate::model::PrState::Open, 1),
            chrono::Utc::now(),
        );
        row.found = false;
        row.attached = true;
        row.head_branch = Some(head.to_string());
        row
    }

    /// An engine with the integration on and agent `s1` (branch `feat`, in
    /// repository `o/r`) holding `rows`, stored and loaded as a start would.
    fn engine_with_prs(
        rows: &[crate::model::AgentPr],
    ) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine.github_integration_enabled = true;
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .session_store
            .replace_agent_prs("s1", rows, &crate::model::PrPrefs::default())
            .unwrap();
        engine.seed_pull_requests_from_store();
        engine.record_own_pr_repository(
            "s1",
            crate::git::GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
            },
        );
        (engine, tmp)
    }

    fn stored_row(engine: &Engine, number: u64) -> Option<crate::model::AgentPr> {
        engine
            .session_store
            .load_agent_prs_of("s1")
            .unwrap()
            .into_iter()
            .find(|row| row.number == number)
    }

    /// Switching the GitHub integration off forgets the repository the
    /// pull-request sync read, and the search keeps finding the agent by the
    /// one read from its checkout.
    #[test]
    fn clearing_pull_requests_keeps_the_repository_read_from_the_checkout() {
        let (mut engine, _tmp) = engine_with_prs(&[]);
        engine.checkout_repos.insert(
            "s1".to_string(),
            crate::git::GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/checkout".to_string(),
            },
        );
        engine.clear_agent_prs();
        assert!(engine.pr_own_repos.is_empty());
        assert_eq!(
            engine.spine().sessions[0]
                .own_repository
                .as_ref()
                .map(|r| r.owner_repo.as_str()),
            Some("o/checkout")
        );
    }

    /// Deleting an agent drops both repositories dux read for it.
    #[test]
    fn deleting_an_agent_forgets_its_own_repository() {
        let (mut engine, _tmp) = engine_with_prs(&[]);
        engine.checkout_repos.insert(
            "s1".to_string(),
            crate::git::GitHubRemote {
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
            },
        );
        engine
            .finish_delete_session_memory("s1")
            .expect("s1 exists");
        assert!(engine.pr_own_repos.is_empty());
        assert!(engine.checkout_repos.is_empty());
    }

    fn shown_numbers(engine: &Engine) -> Vec<u64> {
        engine.spine().sessions[0]
            .prs
            .iter()
            .map(|pr| pr.number)
            .collect()
    }

    /// Detaching a pull request only attached takes it off the agent, and
    /// leaves the agent's other pull requests and its preferences alone.
    #[test]
    fn detaching_an_attached_pull_request_removes_it_and_leaves_the_preferences_alone() {
        let (mut engine, _tmp) = engine_with_prs(&[found_pr(50, 2, "feat")]);
        engine.gh_status = crate::model::GhStatus::Available;
        engine
            .apply_pr_attach("s1", "github.com", "acme/infra", 12, "Pinned", "OPEN", "")
            .expect("attach");
        assert_eq!(shown_numbers(&engine).len(), 2);

        let update = engine
            .detach_pull_request(
                "s1",
                &crate::model::PrKey::new("github.com", "acme/infra", 12),
            )
            .expect("detach");

        assert_eq!(shown_numbers(&engine), vec![50]);
        assert_eq!(stored_row(&engine, 12), None);
        assert!(stored_row(&engine, 50).is_some());
        assert_eq!(
            engine.session_store.detached_sessions_for_tests(),
            Vec::<String>::new(),
            "a detach no longer switches anything off for the agent"
        );
        assert!(
            update.message.starts_with("Detached acme/infra#12 from ")
                && update.message.contains("Attach it again"),
            "{}",
            update.message
        );
    }

    /// An attach that cannot read the preferences changes nothing, in memory
    /// or on disk.
    #[test]
    fn an_attach_that_cannot_read_the_preferences_changes_nothing() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .session_store
            .break_pr_prefs_table_for_test()
            .unwrap();

        engine
            .apply_pr_attach("s1", "github.com", "o/r", 12, "Pinned", "OPEN", "")
            .expect_err("the preferences cannot be read");

        assert!(engine.agent_prs.values().flatten().all(|row| !row.attached));
        assert_eq!(engine.session_store.attached_prs_for_tests(), Vec::new());
    }

    /// A change whose save fails holds in memory and says so, and the next
    /// change starts from what memory holds, so it does not undo the first,
    /// even when the first took away the agent's last pull request.
    #[test]
    fn a_change_whose_save_fails_holds_for_the_next_change() {
        let (mut engine, _tmp) = engine_with_prs(&[found_pr(1, 1, "a"), found_pr(2, 2, "b")]);
        let other = sample_session("s2", "p1", "other");
        engine.session_store.upsert_session(&other).unwrap();
        engine.sessions.push(other);
        engine
            .session_store
            .replace_agent_prs(
                "s2",
                &[attached_only_pr(77, "acme/infra", "x")],
                &crate::model::PrPrefs::default(),
            )
            .unwrap();
        engine.seed_pull_requests_from_store();
        engine.session_store.run_sql_for_tests(
            "create trigger refuse_pr_writes before insert on session_pull_requests \
             begin select raise(fail, 'disk full'); end; \
             create trigger refuse_pr_deletes before delete on session_pull_requests \
             begin select raise(fail, 'disk full'); end;",
        );
        let key = |n| crate::model::PrKey::new("github.com", "o/r", n);

        for number in [1, 2] {
            let update = engine.hide_pull_request("s1", &key(number)).unwrap();
            assert_eq!(update.tone, crate::statusline::StatusTone::Error);
            assert!(
                update.message.contains("It holds until dux restarts."),
                "{}",
                update.message
            );
        }

        let hidden: Vec<(u64, bool)> = engine.agent_prs["s1"]
            .iter()
            .map(|row| (row.number, row.hidden))
            .collect();
        assert_eq!(hidden, vec![(1, true), (2, true)]);

        let detached = engine
            .detach_pull_request(
                "s2",
                &crate::model::PrKey::new("github.com", "acme/infra", 77),
            )
            .unwrap();
        assert_eq!(detached.tone, crate::statusline::StatusTone::Error);
        let sorted = engine
            .set_pull_request_sort("s2", crate::pr_list::PrSortMode::Manual)
            .unwrap();
        assert_eq!(sorted.tone, crate::statusline::StatusTone::Error);
        assert_eq!(engine.shown_pr("s2"), None);
        assert!(
            engine.agent_prs.get("s2").is_none_or(Vec::is_empty),
            "the detached pull request came back: {:?}",
            engine.agent_prs.get("s2")
        );

        // A due retry of the preferences re-reads the store, which still
        // holds what the failed saves could not replace.
        engine.pr_prefs_retry_at = Some(Instant::now());
        engine.retry_unread_pr_prefs();
        assert!(
            engine.agent_prs.get("s2").is_none_or(Vec::is_empty),
            "the re-read brought the detached pull request back: {:?}",
            engine.agent_prs.get("s2")
        );
        assert_eq!(
            engine.pr_prefs["s2"].sort_mode,
            crate::pr_list::PrSortMode::Manual
        );
        let hidden: Vec<(u64, bool)> = engine.agent_prs["s1"]
            .iter()
            .map(|row| (row.number, row.hidden))
            .collect();
        assert_eq!(hidden, vec![(1, true), (2, true)]);
    }

    /// With the preferences unreadable no sync result is applied for an agent
    /// with nothing attached, since it may be one the user detached; the
    /// stored badge still shows, because being out of sight is recorded on
    /// the row itself. Once a retry reads them, autodetection applies again.
    #[test]
    fn unreadable_preferences_hold_off_autodetection_until_they_read() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 7,
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                state: "OPEN".to_string(),
                title: "Detected".to_string(),
                url: String::new(),
            },
            crate::storage::SeededPr::Found,
        );
        engine
            .session_store
            .break_pr_prefs_table_for_test()
            .unwrap();

        // Whether a pull request is out of sight is on its own row, so the
        // stored one still shows; only detection waits for the preferences.
        engine.seed_pull_requests_from_store();
        assert_eq!(engine.shown_pr("s1").map(|pr| pr.number), Some(7));

        let pr = crate::model::PrInfo {
            number: 8,
            state: crate::model::PrState::Open,
            title: "Synced".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://github.com/o/r/pull/8".into(),
            ..Default::default()
        };
        let sync = || {
            crate::worker::WorkerEvent::PrStatusReady(vec![crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                answers: vec![crate::worker::PrSyncAnswer::Found(pr.clone())],
                asked: Vec::new(),
                own_repo: None,
            }])
        };
        engine.process_worker_event(sync());
        assert_eq!(
            engine.shown_pr("s1").map(|pr| pr.number),
            Some(7),
            "nothing is added while the cutoff that may hide it cannot be read"
        );

        engine.retry_unread_pr_prefs();
        assert!(engine.pr_prefs_retry_at.is_some(), "not due yet");
        engine
            .session_store
            .restore_pr_prefs_table_for_test()
            .unwrap();
        engine.pr_prefs_retry_at = Some(Instant::now());
        engine.retry_unread_pr_prefs();
        assert_eq!(engine.pr_prefs_retry_at, None);
        engine.process_worker_event(sync());
        assert_eq!(engine.shown_pr("s1").map(|pr| pr.number), Some(8));
    }

    /// Detach, hide and show need no GitHub integration: with it off, each
    /// changes the stored row and nothing is shown for it, and each one that
    /// has nothing to do says so and changes nothing.
    #[test]
    fn detach_hide_and_show_work_with_the_integration_off_and_confirm_what_they_leave() {
        let mut both = found_pr(12, 2, "feat");
        both.attached = true;
        let (mut engine, _tmp) =
            engine_with_prs(&[both, attached_only_pr(77, "acme/infra", "main")]);
        engine.github_integration_enabled = false;
        engine.clear_agent_prs();
        let twelve = crate::model::PrKey::new("github.com", "o/r", 12);
        let seventy_seven = crate::model::PrKey::new("github.com", "acme/infra", 77);

        let update = engine.detach_pull_request("s1", &twelve).unwrap();
        let row = stored_row(&engine, 12).expect("a found row stays");
        assert!(row.found && !row.attached);
        assert!(
            update.message.starts_with("Detached #12 from ")
                && update.message.contains("found it on branch \"feat\""),
            "{}",
            update.message
        );

        let update = engine.detach_pull_request("s1", &twelve).unwrap();
        assert_eq!(stored_row(&engine, 12), Some(row.clone()));
        assert!(
            update.message.contains("nothing to detach"),
            "{}",
            update.message
        );

        let update = engine.hide_pull_request("s1", &seventy_seven).unwrap();
        assert!(!stored_row(&engine, 77).unwrap().hidden);
        assert!(
            update.message.starts_with("acme/infra#77 on ") && update.message.contains("detach it"),
            "{}",
            update.message
        );

        let update = engine.hide_pull_request("s1", &twelve).unwrap();
        assert!(stored_row(&engine, 12).unwrap().hidden);
        assert!(
            update.message.starts_with("Hid #12 on "),
            "{}",
            update.message
        );
        let update = engine.hide_pull_request("s1", &twelve).unwrap();
        assert!(
            update.message.contains("already hidden"),
            "{}",
            update.message
        );

        let update = engine.show_pull_request("s1", &twelve).unwrap();
        assert!(!stored_row(&engine, 12).unwrap().hidden);
        assert!(
            update.message.contains("is back on") && update.message.contains("the place it had"),
            "{}",
            update.message
        );
        let update = engine.show_pull_request("s1", &twelve).unwrap();
        assert!(
            update.message.contains("is not hidden"),
            "{}",
            update.message
        );

        let unknown = engine
            .hide_pull_request("s1", &crate::model::PrKey::new("github.com", "o/r", 99))
            .unwrap_err()
            .to_string();
        assert!(unknown.contains(UNKNOWN_PULL_REQUEST_MARKER), "{unknown}");
        assert!(engine.shown_pr("s1").is_none());
        let view = &engine.spine().sessions[0];
        assert!(
            view.pr.is_none() && view.prs.is_empty() && view.prs_hidden.is_empty(),
            "with the integration off nothing is shown, whatever changed"
        );
    }

    /// The branch list in memory follows a write to it, and the agent's
    /// revision moves with it; writing the same list again moves nothing.
    #[test]
    fn a_branch_list_write_reaches_memory_and_moves_the_revision() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let seen = [crate::branch_history::SeenBranch {
            name: "spike".to_string(),
            identity: None,
            tip: None,
        }];

        engine.record_offered_branches("s1", &seen);
        let names: Vec<String> = engine.branch_histories["s1"]
            .iter()
            .map(|entry| entry.name.clone())
            .collect();
        assert!(names.contains(&"spike".to_string()), "{names:?}");
        let revision = engine.pr_revision.get("s1").copied();
        assert!(revision.is_some());

        engine.record_offered_branches("s1", &seen);
        assert_eq!(engine.pr_revision.get("s1").copied(), revision);
    }

    /// The branch list leads with the branch checked out now and lists the
    /// rest newest first. It puts each pull request of the agent's own
    /// repository on the branch GitHub names as its head, under the branch's name now or
    /// one it had before a rename; the rest are listed apart: attached ones,
    /// those from another repository whose head happens to share a name, one
    /// found on the leading branch while the worktree was on it, and one whose
    /// head is not known yet. The rename warning reads the same names, and falls back to the
    /// open pull request shown while no head branch is known.
    #[test]
    fn the_branch_list_groups_pull_requests_by_former_names() {
        use chrono::TimeZone;
        let on_old_name = found_pr(12, 3, "old-feat");
        let mut merged = found_pr(7, 1, "spike");
        merged.state = crate::model::PrState::Merged;
        let mut unknown_head = found_pr(8, 2, "x");
        unknown_head.head_branch = None;
        let found_on_main = found_pr(9, 4, "main");
        let mut elsewhere_on_feat = attached_only_pr(77, "acme/infra", "feat");
        elsewhere_on_feat.gh_created_at =
            Some(chrono::Utc.with_ymd_and_hms(2026, 1, 9, 0, 0, 0).unwrap());
        let (mut engine, _tmp) = engine_with_prs(&[
            on_old_name,
            merged,
            unknown_head.clone(),
            found_on_main,
            elsewhere_on_feat,
        ]);
        let day = |d| Some(chrono::Utc.with_ymd_and_hms(2026, 1, d, 0, 0, 0).unwrap());
        engine.projects.push(crate::model::Project {
            leading_branch: Some("main".to_string()),
            ..sample_project("p1", "/src/p1")
        });
        engine.branch_histories.insert(
            "s1".to_string(),
            vec![
                crate::branch_history::BranchHistoryEntry {
                    name: "main".to_string(),
                    born_here: false,
                    identity: None,
                    tip: None,
                    first_seen_at: day(2),
                    former_names: Vec::new(),
                },
                crate::branch_history::BranchHistoryEntry {
                    name: "spike".to_string(),
                    born_here: true,
                    identity: None,
                    tip: None,
                    first_seen_at: day(1),
                    former_names: Vec::new(),
                },
                crate::branch_history::BranchHistoryEntry {
                    name: "feat".to_string(),
                    born_here: false,
                    identity: None,
                    tip: None,
                    first_seen_at: day(3),
                    former_names: vec!["old-feat".to_string()],
                },
                crate::branch_history::BranchHistoryEntry {
                    name: "later".to_string(),
                    born_here: true,
                    identity: None,
                    tip: None,
                    first_seen_at: day(5),
                    former_names: Vec::new(),
                },
            ],
        );

        let view = engine.pull_request_branches("s1").unwrap();

        let names: Vec<(&str, bool, Vec<u64>)> = view
            .branches
            .iter()
            .map(|b| {
                (
                    b.name.as_str(),
                    b.current,
                    b.prs.iter().map(|k| k.number).collect(),
                )
            })
            .collect();
        assert_eq!(
            names,
            vec![
                ("feat", true, vec![12]),
                ("later", false, vec![]),
                ("spike", false, vec![7])
            ]
        );
        assert_eq!(view.branches[0].former_names, vec!["old-feat".to_string()]);
        assert_eq!(
            view.on_no_listed_branch
                .iter()
                .map(|k| (k.owner_repo.as_str(), k.number))
                .collect::<Vec<_>>(),
            vec![("acme/infra", 77), ("o/r", 9), ("o/r", 8)]
        );
        assert_eq!(engine.rename_open_pull_request("s1"), Some(12));

        let (engine, _tmp) = engine_with_prs(&[unknown_head]);
        assert_eq!(engine.rename_open_pull_request("s1"), Some(8));
    }

    /// Before any answer has named the agent's own repository, a found pull
    /// request sits under its branch and is named by number alone, and the
    /// rename warning sees it, as long as every found one is in the same
    /// repository whatever its case; an attached-only one stays apart under
    /// its repository's name. Found ones from two repositories (the origin
    /// changed) leave none of them the agent's own until the repository is
    /// read.
    #[test]
    fn a_found_pull_request_is_the_agents_own_before_its_repository_is_known_while_found_ones_agree()
     {
        let on_feat = found_pr(12, 3, "feat");
        let mut shouted = found_pr(13, 2, "feat");
        shouted.owner_repo = "O/R".to_string();
        let attached_on_feat = attached_only_pr(77, "acme/infra", "feat");
        let (mut engine, _tmp) =
            engine_with_prs(&[on_feat.clone(), shouted.clone(), attached_on_feat.clone()]);
        engine.pr_own_repos.remove("s1");
        let view = engine.pull_request_branches("s1").unwrap();
        assert_eq!(
            view.branches
                .iter()
                .map(|b| {
                    let mut prs: Vec<u64> = b.prs.iter().map(|k| k.number).collect();
                    prs.sort_unstable();
                    (b.name.as_str(), prs)
                })
                .collect::<Vec<(&str, Vec<u64>)>>(),
            vec![("feat", vec![12, 13])]
        );
        assert_eq!(
            view.on_no_listed_branch
                .iter()
                .map(|k| k.number)
                .collect::<Vec<_>>(),
            vec![77]
        );
        assert_eq!(engine.pull_request_label("s1", &on_feat), "#12");
        assert_eq!(
            engine.pull_request_label("s1", &attached_on_feat),
            "acme/infra#77"
        );
        assert_eq!(engine.rename_open_pull_request("s1"), Some(12));

        let mut former = found_pr(5, 4, "feat");
        former.owner_repo = "old/origin".to_string();
        let (mut engine, _tmp) = engine_with_prs(&[on_feat.clone(), former.clone()]);
        engine.pr_own_repos.remove("s1");
        let view = engine.pull_request_branches("s1").unwrap();
        assert!(view.branches.iter().all(|b| b.prs.is_empty()));
        let mut apart: Vec<(String, u64)> = view
            .on_no_listed_branch
            .iter()
            .map(|k| (k.owner_repo.clone(), k.number))
            .collect();
        apart.sort_unstable();
        assert_eq!(
            apart,
            vec![("o/r".to_string(), 12), ("old/origin".to_string(), 5)]
        );
        assert_eq!(engine.pull_request_label("s1", &on_feat), "o/r#12");
        assert_eq!(engine.pull_request_label("s1", &former), "old/origin#5");
        assert_eq!(engine.rename_open_pull_request("s1"), None);
        assert!(engine.spine().sessions[0].prs.iter().all(|pr| !pr.own_repo));
    }

    /// The sort mode and every move rewrite the order the agent shows, and
    /// each answer says what happened: a move from the automatic order
    /// switches to the user's own and says whether a saved one was replaced,
    /// a move in the user's own order is quiet on the web, and a move with
    /// nowhere to go, a position outside the list and a drag over a list that
    /// changed each leave the order as it was.
    #[test]
    fn sorting_and_moving_rewrite_the_order_and_say_how() {
        use crate::pr_list::{MoveTo, PrSortMode};
        let (mut engine, _tmp) = engine_with_prs(&[
            found_pr(1, 1, "a"),
            found_pr(2, 2, "b"),
            found_pr(3, 3, "c"),
        ]);
        let key = |n| crate::model::PrKey::new("github.com", "o/r", n);
        assert_eq!(shown_numbers(&engine), vec![3, 2, 1]);
        assert_eq!(engine.spine().sessions[0].pr_sort, "automatic");

        let update = engine
            .move_pull_request("s1", &key(1), MoveTo::Top)
            .unwrap();
        assert_eq!(shown_numbers(&engine), vec![1, 3, 2]);
        assert_eq!(engine.spine().sessions[0].pr_sort, "manual");
        assert!(
            update.message.starts_with("Moved #1 to the top on ")
                && update
                    .message
                    .contains("choose Automatic under Sort to go back"),
            "{}",
            update.message
        );

        let update = engine
            .set_pull_request_sort("s1", PrSortMode::Automatic)
            .unwrap();
        assert_eq!(shown_numbers(&engine), vec![3, 2, 1]);
        assert!(
            update
                .message
                .contains("automatic order: open, draft, merged, closed"),
            "{}",
            update.message
        );

        let update = engine.move_pull_request("s1", &key(2), MoveTo::Up).unwrap();
        assert_eq!(shown_numbers(&engine), vec![2, 3, 1]);
        assert!(
            update
                .message
                .contains("the order you had saved before is replaced"),
            "{}",
            update.message
        );

        let update = engine.move_pull_request("s1", &key(2), MoveTo::Up).unwrap();
        assert!(
            update.message.contains("already at the top"),
            "{}",
            update.message
        );
        let update = engine
            .move_pull_request("s1", &key(1), MoveTo::Down)
            .unwrap();
        assert!(
            update.message.contains("already at the bottom"),
            "{}",
            update.message
        );
        assert_eq!(shown_numbers(&engine), vec![2, 3, 1]);

        let update = engine
            .move_pull_request("s1", &key(1), MoveTo::Position(1))
            .unwrap();
        assert_eq!(shown_numbers(&engine), vec![1, 2, 3]);
        assert!(update.message.starts_with("Moved #1 to position 1 on "));
        assert!(update.quiet_on.web && !update.quiet_on.tui);

        let refused = engine
            .move_pull_request("s1", &key(1), MoveTo::Position(4))
            .unwrap_err()
            .to_string();
        assert!(
            refused.ends_with("shows 3 pull requests; a position is 1 to 3."),
            "{refused}"
        );

        let update = engine
            .set_pull_request_sort("s1", PrSortMode::Manual)
            .unwrap();
        assert!(
            update.message.contains("already in your order"),
            "{}",
            update.message
        );

        let update = engine
            .reorder_pull_requests("s1", &[key(1), key(2)])
            .unwrap();
        assert_eq!(update.tone, crate::statusline::StatusTone::Warning);
        assert!(update.message.contains("changed while you were dragging"));
        assert_eq!(shown_numbers(&engine), vec![1, 2, 3]);
        engine
            .reorder_pull_requests("s1", &[key(3), key(1), key(2)])
            .unwrap();
        assert_eq!(shown_numbers(&engine), vec![3, 1, 2]);

        engine.hide_pull_request("s1", &key(3)).unwrap();
        let refused = engine
            .move_pull_request("s1", &key(3), MoveTo::Top)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("is hidden"), "{refused}");
    }

    /// Attaching adds beside the pull requests dux found, says how many the
    /// agent has and which one the banner shows, and leaves the hide cutoff
    /// alone. Attaching one already attached, or one dux found, says so.
    #[test]
    fn attaching_adds_beside_the_found_pull_requests_and_keeps_the_hide_cutoff() {
        let (mut engine, _tmp) = engine_with_prs(&[found_pr(50, 5, "feat")]);
        let cutoff = crate::model::PrPrefs {
            hide_created_before: Some(chrono::Utc::now()),
            ..Default::default()
        };
        let rows = engine.session_store.load_agent_prs_of("s1").unwrap();
        engine
            .session_store
            .replace_agent_prs("s1", &rows, &cutoff)
            .unwrap();
        engine.seed_pull_requests_from_store();

        let message = engine
            .apply_pr_attach("s1", "github.com", "o/r", 12, "Mine", "OPEN", "")
            .expect("attach");

        assert_eq!(shown_numbers(&engine), vec![50, 12]);
        assert!(stored_row(&engine, 12).is_some_and(|row| row.attached && !row.found));
        assert!(stored_row(&engine, 50).is_some_and(|row| row.found && !row.attached));
        assert_eq!(
            engine.session_store.detached_sessions_for_tests(),
            vec!["s1".to_string()],
            "only the import sets or clears the cutoff"
        );
        assert!(
            message.to_string().starts_with("Attached #12 to ")
                && message.to_string().contains(
                    "It has 2 pull requests now; the banner shows #50 because open ones come first."
                ),
            "{message}"
        );

        let again = engine
            .apply_pr_attach("s1", "github.com", "o/r", 12, "Mine", "OPEN", "")
            .expect("attach again");
        assert!(again.to_string().contains("is already attached"), "{again}");
        let found = engine
            .apply_pr_attach("s1", "github.com", "o/r", 50, "Found", "OPEN", "")
            .expect("attach the found one");
        assert!(
            found.to_string().contains("was already found on"),
            "{found}"
        );
        assert!(stored_row(&engine, 50).is_some_and(|row| row.found && row.attached));
    }

    /// Hiding finished pull requests is a live rule over every reader: the
    /// merged one leaves the list beside an open one without its flag being
    /// written, cannot be shown or moved by hand while hidden, and comes back
    /// when the setting goes off.
    #[test]
    fn hiding_finished_pull_requests_is_a_live_rule_the_toggle_confirms() {
        let mut merged = found_pr(11, 1, "feat");
        merged.state = crate::model::PrState::Merged;
        let (mut engine, _tmp) = engine_with_prs(&[found_pr(12, 2, "feat"), merged]);
        let eleven = crate::model::PrKey::new("github.com", "o/r", 11);

        let on = engine.toggle_hide_finished_pull_requests();
        assert!(engine.config.ui.hide_finished_pull_requests);
        assert_eq!(on.message, pull_requests::HIDE_FINISHED_ON);
        assert_eq!(shown_numbers(&engine), vec![12]);
        let view = &engine.spine().sessions[0];
        assert_eq!(view.prs_hidden.len(), 1);
        assert_eq!(
            view.prs_hidden[0].hidden_reason,
            Some(crate::viewmodel::PrHiddenReason::Finished)
        );
        assert!(
            !stored_row(&engine, 11).unwrap().hidden,
            "no flag is written"
        );

        let show = engine.show_pull_request("s1", &eleven).unwrap();
        assert!(
            show.message.contains("because it is finished"),
            "{}",
            show.message
        );
        assert_eq!(
            show.tone,
            crate::statusline::StatusTone::Warning,
            "{}",
            show.message
        );
        let moved = engine
            .move_pull_request("s1", &eleven, crate::pr_list::MoveTo::Top)
            .unwrap();
        assert!(
            moved.message.contains("because it is finished"),
            "{}",
            moved.message
        );
        assert_eq!(
            moved.tone,
            crate::statusline::StatusTone::Warning,
            "{}",
            moved.message
        );
        assert_eq!(shown_numbers(&engine), vec![12]);
        // A client following either change reads it as not made.
        for (json, kind) in [
            (
                r#"{"command":"show_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":11}}}"#,
                crate::operations::OperationKind::PrShow,
            ),
            (
                r#"{"command":"move_pull_request","args":{"session_id":"s1","pr":{"host":"github.com","owner_repo":"o/r","number":11},"to":"top"}}"#,
                crate::operations::OperationKind::PrMove,
            ),
        ] {
            let command: crate::wire::WireCommand = serde_json::from_str(json).expect(json);
            let outcome = engine.apply_wire_operation(command, kind).expect(json);
            let id = outcome.operation_id.expect(json);
            let record = engine.operations.view(&id, Instant::now()).expect(json);
            assert_eq!(
                record.state,
                crate::operations::OperationState::Failed,
                "{json}: {}",
                record.message
            );
            assert!(record.message.contains("because it is finished"), "{json}");
        }

        let off = engine.toggle_hide_finished_pull_requests();
        assert_eq!(off.message, pull_requests::HIDE_FINISHED_OFF);
        assert_eq!(shown_numbers(&engine), vec![12, 11]);
    }

    /// A hide and a show each outlive a restart: the rows are rebuilt from
    /// the database exactly as a fresh start does.
    #[test]
    fn a_hide_survives_a_restart_and_a_show_survives_one_too() {
        fn reboot(engine: &mut Engine) {
            engine.clear_agent_prs();
            engine.pr_prefs.clear();
            engine.seed_pull_requests_from_store();
        }
        let (mut engine, _tmp) = engine_with_prs(&[found_pr(12, 1, "feat")]);
        let key = crate::model::PrKey::new("github.com", "o/r", 12);

        engine.hide_pull_request("s1", &key).expect("hide");
        reboot(&mut engine);
        assert!(
            engine.shown_pr("s1").is_none(),
            "the hide outlives the process"
        );

        engine.show_pull_request("s1", &key).expect("show");
        reboot(&mut engine);
        assert_eq!(engine.shown_pr("s1").map(|p| p.number), Some(12));
    }

    #[test]
    fn seeding_loads_no_pull_requests_when_github_integration_is_off() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = false;
        engine
            .session_store
            .upsert_session(&sample_session("s1", "p1", "feat"))
            .expect("seed session");
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 42,
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                state: "OPEN".to_string(),
                title: "A PR".to_string(),
                url: "u".to_string(),
            },
            crate::storage::SeededPr::Found,
        );

        engine.seed_pull_requests_from_store();
        assert!(engine.agent_prs.is_empty());
    }

    /// The new-tab default provider resolution is core-owned (both Rust
    /// surfaces call it): the session's project's `default_provider`, falling
    /// back to the global config default only when the project is missing.
    #[test]
    fn default_provider_for_new_tab_prefers_the_project_then_the_global_default() {
        let (mut engine, _tmp) = test_engine();
        engine.config.defaults.provider = "claude".to_string();
        let mut project = sample_project("p1", "/tmp/p1");
        project.default_provider = ProviderKind::new("codex");
        engine.projects.push(project);

        // Project present: its default_provider wins.
        assert_eq!(
            engine.default_provider_for_new_tab(Some("p1")).as_str(),
            "codex"
        );
        // Project missing: fall back to the global config default.
        assert_eq!(
            engine.default_provider_for_new_tab(Some("nope")).as_str(),
            "claude"
        );
    }

    #[test]
    fn change_agent_provider_pins_previous_when_running() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session.provider = ProviderKind::new("claude");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // Spawn a real `cat` PTY so the session counts as running.
        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            worktree.path(),
            24,
            80,
            engine.config.ui.agent_scrollback_lines,
            &[],
        )
        .expect("spawn cat provider");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("codex"))
            .expect("swap provider while running");

        assert!(outcome.running, "a PTY is live for this session");
        assert_eq!(outcome.previous.as_str(), "claude");
        // The persisted provider is the new one...
        assert_eq!(engine.sessions[0].provider.as_str(), "codex");
        // ...but the previously-running provider is pinned so labels stay true.
        // The pin map is keyed by TAB id, so the key is the session-slot tab id
        // resolved from the record, and `running_provider_for` reads it back
        // through the same resolver: the write and the read cannot drift apart.
        let slot = engine.sessions[0].slot_tab_id().to_string();
        assert_eq!(
            engine
                .running_provider_pins
                .get(TabIdRef::new(&slot))
                .map(super::super::model::ProviderKind::as_str),
            Some("claude")
        );
        assert_eq!(
            engine.running_provider_for(&engine.sessions[0]).as_str(),
            "claude",
            "the pane label reads the pin under the slot tab id"
        );

        // A second swap while still running must NOT overwrite the pin: the PTY
        // is still the original provider until the user relaunches.
        engine
            .change_agent_provider("s1", &ProviderKind::new("opencode"))
            .expect("second swap while running");
        assert_eq!(
            engine
                .running_provider_pins
                .get(TabIdRef::new(&slot))
                .map(super::super::model::ProviderKind::as_str),
            Some("claude"),
            "the pin records what's actually spawned, not the latest selection"
        );

        // Clean up so the PTY doesn't outlive the test.
        engine.providers.remove(TabIdRef::new("s1-slot"));
    }

    #[test]
    fn change_agent_provider_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .change_agent_provider("ghost", &ProviderKind::new("codex"))
            .map(|_| ())
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }

    #[test]
    fn set_last_focused_tab_persists_a_live_extra_tab() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        // Its slot tab stored too, as every agent's is.
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        engine
            .set_last_focused_tab("s1", Some("tab-1"))
            .expect("persist focus");

        assert_eq!(
            engine.sessions[0].last_focused_tab.as_deref(),
            Some("tab-1")
        );
        engine.wait_for_focused_tab_writes();
        let reloaded = engine.session_store.load_sessions().expect("reload");
        let s = reloaded.iter().find(|s| s.id == "s1").expect("row");
        assert_eq!(s.last_focused_tab.as_deref(), Some("tab-1"));
    }

    /// The remembered tab is saved on a worker: the switch returns with the
    /// choice in force while an earlier write still holds the database, and
    /// the database has it once that write is done.
    #[test]
    fn set_last_focused_tab_does_not_wait_for_the_database() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        // Its slot tab stored too, as every agent's is.
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        let earlier =
            crate::changes_lane::ticket(&focused_tab_lane(&engine.paths.sessions_db_path)).wait();

        engine
            .set_last_focused_tab("s1", Some("tab-1"))
            .expect("the switch is taken");
        assert_eq!(
            engine.sessions[0].last_focused_tab.as_deref(),
            Some("tab-1")
        );
        let stored = |engine: &Engine| {
            engine.session_store.load_sessions().unwrap()[0]
                .last_focused_tab
                .clone()
        };
        assert_eq!(stored(&engine), None, "not written while the lane is held");

        drop(earlier);
        engine.wait_for_focused_tab_writes();
        assert_eq!(stored(&engine).as_deref(), Some("tab-1"));
    }

    #[test]
    fn set_last_focused_tab_normalizes_session_id_to_none() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        engine.set_last_focused_tab("s1", Some("tab-1")).ok();
        engine
            .set_last_focused_tab("s1", Some("s1"))
            .expect("normalize session-slot id");

        assert_eq!(engine.sessions[0].last_focused_tab, None);
        engine.wait_for_focused_tab_writes();
        let reloaded = engine.session_store.load_sessions().expect("reload");
        assert_eq!(reloaded[0].last_focused_tab, None);
    }

    #[test]
    fn set_last_focused_tab_normalizes_a_foreign_or_unknown_tab_to_none() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let other_session = sample_session("s2", "p1", "other");
        engine.session_store.upsert_session(&other_session).unwrap();
        engine.sessions.push(other_session);
        let foreign_tab = AgentTab {
            id: "tab-2".to_string(),
            session_id: "s2".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&foreign_tab).unwrap();
        engine
            .agent_tabs
            .insert(TabId::new(foreign_tab.id.clone()), foreign_tab);

        engine
            .set_last_focused_tab("s1", Some("tab-2"))
            .expect("foreign tab normalizes, does not error");
        assert_eq!(engine.sessions[0].last_focused_tab, None);

        engine
            .set_last_focused_tab("s1", Some("does-not-exist"))
            .expect("unknown tab normalizes, does not error");
        assert_eq!(engine.sessions[0].last_focused_tab, None);
    }

    #[test]
    fn set_last_focused_tab_unknown_session_errors() {
        let (mut engine, _tmp) = test_engine();
        let err = engine
            .set_last_focused_tab("ghost", Some("tab-1"))
            .unwrap_err();
        assert!(err.to_string().contains("unknown session"), "err: {err}");
    }
}

#[cfg(test)]
mod tab_ops_tests {
    use super::*;
    use crate::engine::test_support::{sample_session, test_engine};
    use crate::model::{AgentTab, SessionStatus};
    use crate::pty::PtyClient;
    use crate::worker::{AgentLaunchFailedData, AgentLaunchKind, AgentLaunchReadyData};

    fn spawn_cat(cwd: &std::path::Path) -> PtyClient {
        PtyClient::spawn_with_env("cat", &[], cwd, 24, 80, 1000, &[]).expect("spawn cat")
    }

    fn extra_tab(id: &str, session_id: &str, provider: &str) -> AgentTab {
        AgentTab {
            id: id.to_string(),
            session_id: session_id.to_string(),
            provider: ProviderKind::new(provider),
            sort_order: 1,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn build_tab_launch_request_resume_is_per_provider() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        // Both providers have run in this worktree, so both are resume-eligible.
        session.started_providers = vec!["codex".into(), "claude".into()];
        engine.sessions.push(session.clone());
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let mk = |engine: &Engine| {
            engine.build_tab_launch_request(
                TabId::new("tab-1"),
                Some(ProviderKind::new("codex")),
                session.clone(),
                crate::model::ConversationStart::Resume,
                (24, 80),
                AgentLaunchKind::Tab {
                    is_fresh: false,
                    status_message: "x".into(),
                },
            )
        };
        // The only codex tab coming up resumes when resume is requested.
        let req = mk(&engine);
        assert!(req.resume, "the sole codex tab resumes");
        assert_eq!(req.provider.as_str(), "codex");

        // A DIFFERENT-provider tab launching alongside does NOT block resume:
        // each CLI keeps its own directory-scoped conversation. The session-slot
        // id "s1" runs the session's own provider (claude).
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1")));
        assert!(
            mk(&engine).resume,
            "a claude tab in flight does not block a codex tab's resume"
        );

        // A SECOND codex tab already launching makes this one start fresh.
        let other = extra_tab("tab-2", "s1", "codex");
        engine
            .agent_tabs
            .insert(TabId::new(other.id.clone()), other);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-2")));
        assert!(!mk(&engine).resume, "a second live codex tab starts fresh");
    }

    #[test]
    fn claude_and_opencode_tabs_of_one_agent_both_resume() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        // The session-slot tab is claude; an extra tab is opencode. Both providers
        // have history in the shared worktree.
        session.started_providers = vec!["claude".into(), "opencode".into()];
        engine.sessions.push(session.clone());
        let oc = extra_tab("tab-oc", "s1", "opencode");
        engine.session_store.insert_agent_tab(&oc).unwrap();
        engine.agent_tabs.insert(TabId::new(oc.id.clone()), oc);

        // The opencode tab is already up when the claude session-slot launches.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-oc")));
        let main = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::Reconnect {
                status_message: "x".into(),
            },
        );
        assert!(
            main.resume,
            "claude session-slot resumes despite a live opencode tab"
        );

        // ...and the opencode tab itself resumes despite the live claude one.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1")));
        let oc_req = engine.build_tab_launch_request(
            TabId::new("tab-oc"),
            Some(ProviderKind::new("opencode")),
            session,
            crate::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message: "x".into(),
            },
        );
        assert!(
            oc_req.resume,
            "opencode tab resumes despite a live claude session-slot"
        );
    }

    #[test]
    fn session_slot_tab_starts_fresh_beside_a_same_provider_tab() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session.started_providers = vec!["claude".into()];
        engine.sessions.push(session.clone());
        // Session-slot tab (claude), no other tab live → resumes.
        let main = engine.build_agent_launch_request(
            session.clone(),
            crate::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::Reconnect {
                status_message: "x".into(),
            },
        );
        assert!(main.resume);
        // A live SAME-provider (claude) tab makes the session-slot tab start fresh.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-x")));
        let tab = extra_tab("tab-x", "s1", "claude");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        let main2 = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::Reconnect {
                status_message: "x".into(),
            },
        );
        assert!(
            !main2.resume,
            "a second live claude tab makes the session-slot claude tab fresh too"
        );
    }

    #[test]
    fn should_resume_session_and_tab_resume_decision_diverge_under_collision() {
        // The web session-slot reconnect toast must derive from
        // `tab_resume_decision`, NOT `should_resume_session`: with a live
        // same-provider extra tab, the latter still reports resume-eligible while
        // the actual dispatch downgrades to fresh. This locks that divergence so a
        // regression back to `should_resume_session` for the toast is caught.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session.started_providers = vec!["claude".into()];
        engine.sessions.push(session.clone());
        let tab = extra_tab("tab-x", "s1", "claude");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-x")));

        assert!(
            engine.should_resume_session(&session),
            "the session provider is resume-eligible on its own"
        );
        assert!(
            !engine
                .tab_resume_decision(
                    &session,
                    session.slot_tab_id(),
                    &session.provider,
                    crate::model::ConversationStart::Resume
                )
                .is_resume(),
            "a live same-provider extra tab downgrades the session-slot launch to fresh"
        );
    }

    /// The reconnect plan's ANNOUNCED resume decision must equal the resume the
    /// dispatched request actually uses, under a same-provider extra-tab
    /// collision. Before extraction the TUI announced resume via the
    /// collision-blind `should_resume_session` while the dispatch re-gated via
    /// `tab_resume_decision`, so it promised a resume that launched fresh.
    /// `reconnect_plan` derives BOTH from `tab_resume_decision`, killing the
    /// divergence for both surfaces.
    #[test]
    fn reconnect_plan_announced_resume_matches_the_dispatched_request() {
        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        session.started_providers = vec!["claude".into()];
        session.provider = ProviderKind::new("claude");
        engine.sessions.push(session.clone());
        // A live same-provider extra tab: `should_resume_session` still reports
        // eligible, but `tab_resume_decision` downgrades to fresh.
        let tab = extra_tab("tab-x", "s1", "claude");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-x")));
        assert!(
            engine.should_resume_session(&session),
            "precondition: the collision-blind check still says resume"
        );

        let plan = engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan builds");
        match plan {
            ReconnectPlan::Launch {
                resume, request, ..
            } => {
                assert!(
                    !resume,
                    "the announced resume must respect the same-provider collision (fresh)"
                );
                assert_eq!(
                    request.resume, resume,
                    "the dispatched request's resume must equal the announced one"
                );
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn reconnect_plan_refuses_an_already_connected_normal_reconnect() {
        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::AlreadyConnected { message } => {
                assert!(message.contains("already connected"), "{message}");
            }
            other => panic!("expected AlreadyConnected, got {other:?}"),
        }
    }

    #[test]
    fn reconnect_plan_reports_a_missing_worktree() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/nonexistent/worktree/path".to_string();
        engine.sessions.push(session);

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::WorktreeMissing { message } => {
                assert!(message.contains("no longer exists"), "{message}");
                assert!(message.contains("/nonexistent/worktree/path"), "{message}");
                // The way out exists now, so the sentence names it rather than
                // telling the user to throw the agent away.
                assert!(message.contains("Recreate the working copy"), "{message}");
                assert!(!message.contains("re-create the agent"), "{message}");
            }
            other => panic!("expected WorktreeMissing, got {other:?}"),
        }
    }

    #[test]
    fn change_agent_provider_resume_available_matches_tab_resume_decision_under_collision() {
        // `change_agent_provider` must derive resume_available from
        // `tab_resume_decision`, not the collision-blind `should_resume_session`:
        // with a live same-provider extra tab it must report `false`, like its
        // sibling `change_tab_provider`.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session.started_providers = vec!["claude".into()];
        session.provider = ProviderKind::new("claude");
        engine.sessions.push(session.clone());
        let tab = extra_tab("tab-x", "s1", "claude");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-x")));

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("claude"))
            .unwrap();

        assert!(
            engine.should_resume_session(&engine.sessions[0]),
            "the session provider is resume-eligible on its own"
        );
        assert!(
            !outcome.resume_available,
            "a live same-provider extra tab must downgrade resume_available to false"
        );
    }

    #[test]
    fn a_slot_tab_launch_is_never_its_own_resume_collision() {
        // Both `reconnect_plan` and `change_agent_provider` ask
        // `tab_resume_decision` about the agent's session-slot TAB, and that
        // decision skips the tab it was asked about when it scans for a rival
        // same-provider tab. So the argument must be the slot tab id resolved
        // from the record: hand it any other id and the slot tab's own in-flight
        // launch reads as a rival and silently downgrades the resume to fresh.
        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = tmp.path().to_string_lossy().to_string();
        session.started_providers = vec!["claude".into()];
        session.provider = ProviderKind::new("claude");
        engine.sessions.push(session);
        let slot = engine.slot_tab_id_of(SessionIdRef::new("s1")).to_owned();
        engine.mark_in_flight(InFlightKey::AgentLaunch(slot.clone()));

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan builds")
        {
            ReconnectPlan::Launch {
                resume, request, ..
            } => {
                assert!(resume, "the slot tab's own launch is not a rival tab");
                assert_eq!(request.resume, resume);
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("claude"))
            .expect("swap to the same provider");
        assert!(
            outcome.resume_available,
            "the slot tab's own launch must not veto its own resume here either"
        );
    }

    #[test]
    fn mark_session_provider_started_records_the_passed_provider() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine.mark_session_provider_started("s1", &ProviderKind::new("codex"));
        assert!(engine.sessions[0].has_started_provider(&ProviderKind::new("codex")));
        assert!(!engine.sessions[0].has_started_provider(&ProviderKind::new("opencode")));
    }

    #[test]
    fn create_tab_rejects_an_unconfigured_provider() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let err = engine
            .create_tab(
                "s1",
                ProviderKind::new("definitely-not-a-provider"),
                (24, 80),
            )
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "Provider \"definitely-not-a-provider\" is not configured. Pick one of the configured providers."
        );
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 0);
    }

    #[test]
    fn create_tab_rejects_when_the_per_agent_cap_is_reached() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        // The slot tab is a row like any other, so the cap counts rows and the
        // fixture has to write one.
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        // Default cap is 20 tabs → the slot row plus 19 extras fills it.
        for i in 0..19 {
            let tab = extra_tab(&format!("t{i}"), "s1", "codex");
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        }
        let err = engine
            .create_tab("s1", ProviderKind::new("codex"), (24, 80))
            .unwrap_err();
        assert!(err.to_string().contains("maximum"), "err: {err}");
    }

    #[test]
    fn create_tab_refuses_while_the_session_is_closing() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        // The session is mid-deletion: its worktree is about to be removed, so a
        // fresh provider must not be spawned into it (would race remove_worktree).
        engine.closing_sessions.insert("s1".to_string());
        let err = engine
            .create_tab("s1", ProviderKind::new("codex"), (24, 80))
            .unwrap_err();
        assert!(err.to_string().contains("being deleted"), "err: {err}");
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 0);
    }

    #[test]
    fn change_tab_provider_main_delegates_to_change_agent_provider() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let slot = engine.slot_tab_id_of(SessionIdRef::new("s1")).to_string();
        engine
            .change_tab_provider("s1", &slot, &ProviderKind::new("codex"))
            .unwrap();
        // Delegation mutates the session's own provider (the session-slot tab).
        assert_eq!(engine.sessions[0].provider.as_str(), "codex");
    }

    #[test]
    fn change_tab_provider_support_updates_only_the_tab() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = extra_tab("tab-1", "s1", "claude");
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        engine
            .change_tab_provider("s1", "tab-1", &ProviderKind::new("codex"))
            .unwrap();
        assert_eq!(
            engine.agent_tabs[TabIdRef::new("tab-1")].provider.as_str(),
            "codex"
        );
        // The session's own provider is untouched.
        assert_eq!(engine.sessions[0].provider.as_str(), "claude");
    }

    #[test]
    fn change_tab_provider_reports_resume_available_when_eligible() {
        // Retargeting an extra tab to a provider that has already started in
        // this worktree, and is not live/launching under any other tab, must
        // report resume_available: true rather than the old hardcoded false.
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "claude"));
        engine.mark_session_provider_started("s1", &ProviderKind::new("codex"));
        let tab = extra_tab("tab-1", "s1", "claude");
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let outcome = engine
            .change_tab_provider("s1", "tab-1", &ProviderKind::new("codex"))
            .unwrap();

        assert!(outcome.resume_available);
    }

    #[test]
    fn change_tab_provider_reports_no_resume_when_never_started() {
        // A provider that has never started in this worktree cannot resume,
        // even if it otherwise supports the --continue-style flag.
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "claude"));
        let tab = extra_tab("tab-1", "s1", "claude");
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let outcome = engine
            .change_tab_provider("s1", "tab-1", &ProviderKind::new("codex"))
            .unwrap();

        assert!(!outcome.resume_available);
    }

    #[test]
    fn close_tab_deletes_the_row_and_clears_runtime_maps() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine
            .pty_activity
            .insert("tab-1".to_string(), Instant::now());

        engine.close_tab("s1", "tab-1").unwrap();
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 0);
        assert!(!engine.agent_tabs.contains_key(TabIdRef::new("tab-1")));
        assert!(!engine.pty_activity.contains_key("tab-1"));
    }

    #[test]
    fn close_tab_detaches_the_agent_when_it_was_the_last_live_tab() {
        // The last-tab-detach branch of `close_tab` sets the resulting session
        // status. Seed a real live PTY for the extra tab (and none for the
        // session-slot tab) so the session starts Active, then assert closing
        // that tab flips it to Detached.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        session.status = SessionStatus::Active;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine
            .providers
            .insert(TabId::new("tab-1"), spawn_cat(worktree.path()));

        engine.close_tab("s1", "tab-1").unwrap();

        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Detached,
            "closing the agent's only live tab must detach it"
        );
    }

    #[test]
    fn close_tab_with_a_live_sibling_stays_active() {
        // Companion case: closing a tab while another tab of the SAME
        // agent is still live must leave the session Active, not detach it.
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        session.status = SessionStatus::Active;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine
            .providers
            .insert(TabId::new("tab-1"), spawn_cat(worktree.path()));
        // The session-slot tab (id == "s1") is the live sibling that survives.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));

        engine.close_tab("s1", "tab-1").unwrap();

        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Active,
            "a still-live sibling tab must keep the agent Active"
        );
    }

    /// An agent whose slot tab AND extras are real `agent_tabs` rows, which is
    /// what promotion needs: it deletes the departing row and re-points the
    /// session at a surviving one. `extras` is `(id, provider)` in strip order.
    fn agent_with_tabs(engine: &mut Engine, extras: &[(&str, &str)]) {
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        for (i, (id, provider)) in extras.iter().enumerate() {
            let mut tab = extra_tab(id, "s1", provider);
            tab.sort_order = i64::try_from(i).expect("tab index fits in i64") + 1;
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        }
    }

    #[test]
    fn close_tab_promotes_the_next_tab_when_the_slot_tab_closes() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);

        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");

        assert_eq!(outcome.promoted.as_deref(), Some(TabIdRef::new("t2")));
        let session = &engine.sessions[0];
        assert_eq!(session.slot_tab_id().as_str(), "t2");
        assert_eq!(
            session.provider.as_str(),
            "codex",
            "the session's provider mirrors whichever tab holds the slot"
        );
        assert!(
            !engine.agent_tabs.contains_key(TabIdRef::new("t2")),
            "the promoted tab is the slot now, so it must not ALSO be an extra"
        );
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t3")));
        assert_eq!(
            engine.tab_ids_for_session("s1"),
            vec![TabId::new("t2"), TabId::new("t3")],
            "enumeration leads with the new slot"
        );
        // The cap counts rows, and one row is gone.
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 2);
        // Persisted, so a restart comes back in exactly this shape.
        let stored = engine.session_store.load_sessions().unwrap();
        assert_eq!(stored[0].slot_tab_id, "t2");
        assert_eq!(stored[0].provider.as_str(), "codex");
        let extras: Vec<String> = engine
            .session_store
            .load_extra_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(extras, vec!["t3".to_string()]);
    }

    #[test]
    fn close_tab_promotes_the_first_tab_in_strip_order_not_the_first_inserted() {
        // The successor is the NEXT PILL, so the order that decides it is the
        // strip's (`sort_order`, then `created_at`), never the map's iteration
        // order or the order the rows happened to be written in.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        for (id, order) in [("late", 9), ("early", 2), ("middle", 5)] {
            let mut tab = extra_tab(id, "s1", "codex");
            tab.sort_order = order;
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        }

        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");

        assert_eq!(outcome.promoted.as_deref(), Some(TabIdRef::new("early")));
    }

    fn strip(engine: &Engine) -> Vec<String> {
        engine
            .ordered_tab_ids_for_session(SessionIdRef::new("s1"))
            .into_iter()
            .map(TabId::into_string)
            .collect()
    }

    fn reorder(engine: &mut Engine, ids: &[&str]) -> anyhow::Result<()> {
        engine
            .apply(Command::ReorderAgentTabs {
                session_id: "s1".to_string(),
                tab_ids: ids.iter().map(|id| (*id).to_string()).collect(),
            })
            .map(|_| ())
    }

    #[test]
    fn a_reorder_puts_the_slot_tab_anywhere_and_persists_every_position() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);

        reorder(&mut engine, &["t3", "s1-slot", "t2"]).expect("reorder");

        assert_eq!(strip(&engine), vec!["t3", "s1-slot", "t2"]);
        let stored = engine.session_store.load_slot_tab_positions().unwrap();
        assert_eq!(stored.get("s1"), Some(&1), "the slot tab's place is stored");
        let mut rows = engine.session_store.load_agent_tabs().unwrap();
        rows.sort_by_key(|t| t.sort_order);
        let stored_order: Vec<&str> = rows.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(stored_order, vec!["t3", "s1-slot", "t2"]);
        assert_eq!(
            engine.sessions[0].slot_tab_id().as_str(),
            "s1-slot",
            "a reorder never moves the slot pointer"
        );
    }

    #[test]
    fn a_reorder_that_is_not_the_exact_set_of_tabs_is_refused() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let refusal = reorder(&mut engine, &["t2"]).unwrap_err().to_string();
        assert_eq!(
            refusal,
            "The agent's tabs changed while you were moving one; try again."
        );

        assert!(reorder(&mut engine, &["t2"]).is_err());
        assert!(reorder(&mut engine, &["t2", "t2"]).is_err());
        assert!(reorder(&mut engine, &["t2", "elsewhere"]).is_err());
        assert_eq!(strip(&engine), vec!["s1-slot", "t2"]);
    }

    #[test]
    fn closing_the_slot_tab_promotes_the_leftmost_remaining_tab() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        reorder(&mut engine, &["t3", "t2", "s1-slot"]).expect("reorder");

        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");

        assert_eq!(outcome.promoted.as_deref(), Some(TabIdRef::new("t3")));
        assert_eq!(
            strip(&engine),
            vec!["t3", "t2"],
            "the survivors keep their places"
        );
    }

    #[test]
    fn a_promoted_tab_keeps_its_place_in_the_strip() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        reorder(&mut engine, &["t2", "s1-slot", "t3"]).expect("reorder");

        engine.close_tab("s1", "s1-slot").expect("promotion");
        assert_eq!(strip(&engine), vec!["t2", "t3"]);

        reorder(&mut engine, &["t3", "t2"]).expect("reorder the new slot too");
        assert_eq!(strip(&engine), vec!["t3", "t2"]);
    }

    /// An engine seeded from the store the way startup seeds one, on the same
    /// file as `engine`.
    fn restarted_from(engine: &Engine) -> (Engine, crate::test_scratch::ScratchDir) {
        let reopened =
            crate::storage::SessionStore::open(&engine.paths.sessions_db_path).expect("reopen");
        let (mut restarted, tmp) = test_engine();
        restarted.sessions = reopened.load_sessions().unwrap();
        restarted.agent_tabs = reopened
            .load_extra_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| (TabId::new(t.id.clone()), t))
            .collect();
        restarted.slot_tab_positions = reopened.load_slot_tab_positions().unwrap();
        restarted.slot_tab_created_ms = reopened.load_slot_tab_created_ms().unwrap();
        (restarted, tmp)
    }

    #[test]
    fn making_a_tab_first_moves_the_pin_and_nothing_else_and_survives_a_restart() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "opencode")]);
        reorder(&mut engine, &["t3", "s1-slot", "t2"]).expect("reorder");

        let outcome = engine.make_tab_first("s1", "t2").expect("move the pin");

        assert_eq!(outcome, MakeTabFirstOutcome::Moved);
        for engine in [&engine, &restarted_from(&engine).0] {
            assert_eq!(
                strip(engine),
                vec!["t3", "s1-slot", "t2"],
                "every tab is listed once, where it was"
            );
            let session = &engine.sessions[0];
            assert_eq!(session.slot_tab_id().as_str(), "t2");
            assert_eq!(
                session.provider.as_str(),
                "codex",
                "the agent's provider is its first tab's"
            );
            assert_eq!(
                engine
                    .tab_running_provider(session, TabIdRef::new("s1-slot"))
                    .as_str(),
                "claude",
                "the tab that gave up the pin keeps running its own provider"
            );
        }
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 3);
    }

    #[test]
    fn making_the_first_tab_first_changes_nothing() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);

        let outcome = engine.make_tab_first("s1", "s1-slot").expect("no-op");

        assert_eq!(outcome, MakeTabFirstOutcome::AlreadyFirst);
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "s1-slot");
        assert_eq!(engine.sessions[0].provider.as_str(), "claude");
    }

    #[test]
    fn making_a_tab_first_keeps_the_focus_memory_on_the_same_tab() {
        // The memory spells the first tab as absence, so the tab the user was
        // on must be named again once the pin leaves it, and the tab taking the
        // pin is spelled as absence from then on.
        for (remembered, after) in [(None, Some("s1-slot")), (Some("t2"), None)] {
            let (mut engine, _tmp) = test_engine();
            agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "opencode")]);
            engine.set_last_focused_tab("s1", remembered).unwrap();
            engine.wait_for_focused_tab_writes();

            engine.make_tab_first("s1", "t2").expect("move the pin");

            assert_eq!(engine.sessions[0].last_focused_tab.as_deref(), after);
            assert_eq!(
                restarted_from(&engine).0.sessions[0]
                    .last_focused_tab
                    .as_deref(),
                after,
                "the stored memory agrees after a restart"
            );
        }
    }

    /// A focus switch still waiting to be saved when the pin moves lands after
    /// the move, and must not leave the stored memory naming another tab than
    /// the one the user was on.
    #[test]
    fn a_focus_switch_saved_after_the_pin_moves_keeps_the_memory_on_the_same_tab() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "opencode")]);
        engine.set_last_focused_tab("s1", Some("t3")).unwrap();
        engine.wait_for_focused_tab_writes();
        let earlier =
            crate::changes_lane::ticket(&focused_tab_lane(&engine.paths.sessions_db_path)).wait();
        engine.set_last_focused_tab("s1", None).unwrap();

        engine.make_tab_first("s1", "t2").expect("move the pin");
        drop(earlier);
        engine.wait_for_focused_tab_writes();

        assert_eq!(
            engine.sessions[0].last_focused_tab.as_deref(),
            Some("s1-slot")
        );
        assert_eq!(
            restarted_from(&engine).0.sessions[0]
                .last_focused_tab
                .as_deref(),
            Some("s1-slot"),
            "the stored memory names the tab the user was on"
        );
    }

    #[test]
    fn making_a_tab_first_refuses_a_tab_of_another_agent_or_none() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let other = sample_session("s2", "p1", "other");
        engine.session_store.create_session(&other).unwrap();
        engine.sessions.push(other);

        assert!(engine.make_tab_first("s1", "s2-slot").is_err());
        assert!(engine.make_tab_first("s1", "ghost").is_err());
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "s1-slot");
    }

    #[test]
    fn a_failure_to_store_a_new_first_tab_leaves_everything_as_it_was() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine
            .session_store
            .break_sessions_table_for_test()
            .unwrap();

        assert!(engine.make_tab_first("s1", "t2").is_err());

        let session = &engine.sessions[0];
        assert_eq!(session.slot_tab_id().as_str(), "s1-slot");
        assert_eq!(session.provider.as_str(), "claude");
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t2")));
        assert!(!engine.agent_tabs.contains_key(TabIdRef::new("s1-slot")));
        assert_eq!(strip(&engine), vec!["s1-slot", "t2"]);
    }

    #[test]
    fn reconnecting_a_stopped_agent_launches_its_slot_tab_wherever_it_sits_and_resumes_it() {
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        {
            let session = &mut engine.sessions[0];
            session.started_providers = vec![session.provider.as_str().to_string()];
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = tmp.path().to_string_lossy().to_string();
        }
        reorder(&mut engine, &["t2", "t3", "s1-slot"]).expect("reorder");

        let plan = engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan builds");

        match plan {
            ReconnectPlan::Launch {
                resume, request, ..
            } => {
                assert_eq!(
                    request.tab_id.as_str(),
                    "s1-slot",
                    "the slot tab is the one started, not the leftmost"
                );
                assert!(resume, "position does not take the slot tab's resume away");
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn a_new_tab_after_a_reorder_joins_the_right_hand_end() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        reorder(&mut engine, &["t3", "s1-slot", "t2"]).expect("reorder");

        // What `create_tab` stores for the next tab: one past the highest position.
        let next = engine
            .session_store
            .max_tab_sort_order("s1")
            .unwrap()
            .unwrap_or(0)
            + 1;
        let mut tab = extra_tab("t4", "s1", "opencode");
        tab.sort_order = next;
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("t4"), tab);

        assert_eq!(strip(&engine), vec!["t3", "s1-slot", "t2", "t4"]);
    }

    #[test]
    fn a_reordered_strip_comes_back_the_same_after_a_restart() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        reorder(&mut engine, &["t3", "s1-slot", "t2"]).expect("reorder");

        // A restart: a fresh connection to the same file, and an engine seeded
        // the way startup seeds it.
        let reopened =
            crate::storage::SessionStore::open(&engine.paths.sessions_db_path).expect("reopen");
        let (mut restarted, _tmp2) = test_engine();
        restarted.sessions = reopened.load_sessions().unwrap();
        restarted.agent_tabs = reopened
            .load_extra_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| (TabId::new(t.id.clone()), t))
            .collect();
        restarted.slot_tab_positions = reopened.load_slot_tab_positions().unwrap();

        assert_eq!(strip(&restarted), vec!["t3", "s1-slot", "t2"]);
    }

    #[test]
    fn dragging_a_tab_renames_no_label() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "claude"), ("t3", "claude")]);
        // Created in the order slot, t2, t3: the labels follow that.
        let now = Utc::now();
        engine.sessions[0].created_at = now - chrono::Duration::seconds(30);
        engine
            .agent_tabs
            .get_mut(TabIdRef::new("t2"))
            .unwrap()
            .created_at = now - chrono::Duration::seconds(20);
        engine
            .agent_tabs
            .get_mut(TabIdRef::new("t3"))
            .unwrap()
            .created_at = now - chrono::Duration::seconds(10);
        engine.sessions[0].provider = ProviderKind::new("claude");
        let labels = |engine: &Engine| -> std::collections::BTreeMap<String, String> {
            engine
                .tab_strip_labels(SessionIdRef::new("s1"))
                .into_iter()
                .map(|(id, label)| (id.into_string(), label))
                .collect()
        };
        let before = labels(&engine);
        assert_eq!(before["t3"], "claude 3");

        reorder(&mut engine, &["t3", "t2", "s1-slot"]).expect("reorder");

        assert_eq!(labels(&engine), before, "a reorder renames nothing");
    }

    #[test]
    fn promotion_leaves_the_successors_identity_and_runtime_untouched() {
        // Nothing is re-keyed: the promoted tab keeps its id, its PTY, its
        // attention flag and every other runtime entry it had. That is the whole
        // reason the pointer moves instead of the tab being renamed.
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine
            .providers
            .insert(TabId::new("t2"), spawn_cat(tmp.path()));
        engine.needs_attention.insert(TabId::new("t2"));
        engine
            .pty_activity
            .insert("t2".to_string(), std::time::Instant::now());
        engine
            .running_provider_pins
            .insert(TabId::new("t2"), ProviderKind::new("opencode"));

        engine.close_tab("s1", "s1-slot").expect("promotion");

        assert!(engine.providers.contains_key(TabIdRef::new("t2")));
        assert!(engine.tab_needs_attention("t2"));
        assert!(engine.pty_activity.contains_key("t2"));
        assert_eq!(
            engine
                .tab_running_provider(&engine.sessions[0], TabIdRef::new("t2"))
                .as_str(),
            "opencode",
            "a pin on the promoted tab still wins, as it did before the promotion"
        );
    }

    #[test]
    fn promoting_a_dormant_successor_detaches_the_agent_and_drops_the_reopen_intent() {
        // Every sibling dormant: the close took the agent's last live process, so
        // it detaches. Closing the SLOT tab is the deliberate "stop this agent"
        // gesture (the same one a clean exit of the slot tab is), so the
        // auto-reopen intent goes with it rather than resurrecting the agent at
        // the next startup sweep.
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine.sessions[0].status = SessionStatus::Active;
        engine.sessions[0].desired_running = true;
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));

        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");

        assert_eq!(outcome.promoted.as_deref(), Some(TabIdRef::new("t2")));
        assert!(outcome.detached);
        assert_eq!(engine.sessions[0].status, SessionStatus::Detached);
        assert!(!engine.sessions[0].desired_running);
    }

    #[test]
    fn promoting_a_live_successor_keeps_the_agent_active() {
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine.sessions[0].status = SessionStatus::Active;
        engine.sessions[0].desired_running = true;
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));
        engine
            .providers
            .insert(TabId::new("t2"), spawn_cat(tmp.path()));

        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");

        assert!(!outcome.detached);
        assert_eq!(engine.sessions[0].status, SessionStatus::Active);
        assert!(
            engine.sessions[0].desired_running,
            "the agent is still running, so its reopen intent stands"
        );
    }

    #[test]
    fn close_tab_refuses_the_last_remaining_tab() {
        // Unchanged behavior: an agent always has a slot, so the last tab's
        // close is the agent's detach, which is a different action.
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[]);

        let err = engine.close_tab("s1", "s1-slot").unwrap_err();

        assert_eq!(err.to_string(), crate::agent_tabs::ONLY_TAB_CLOSE_REFUSAL);
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "s1-slot");
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 1);
    }

    /// The strip labels a session's tabs in strip order with the disambiguating
    /// suffix, and prose names one of them with its first character upper-cased.
    /// Every sentence about a tab reads these, so a confirmation and the pill it
    /// is about cannot name the tab differently.
    #[test]
    fn tab_strip_labels_lead_with_the_slot_tab_and_disambiguate_repeats() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "claude"), ("t3", "codex")]);

        let labels = engine.tab_strip_labels(SessionIdRef::new("s1"));

        assert_eq!(
            labels
                .iter()
                .map(|(id, label)| (id.as_str(), label.as_str()))
                .collect::<Vec<_>>(),
            vec![("s1-slot", "claude"), ("t2", "claude 2"), ("t3", "codex")]
        );
        assert_eq!(
            engine.tab_prose_label(SessionIdRef::new("s1"), TabIdRef::new("t2")),
            Some("Claude 2".to_string())
        );
        assert_eq!(
            engine.tab_prose_label(SessionIdRef::new("s1"), TabIdRef::new("nope")),
            None
        );
    }

    /// A tab retargeted while running keeps showing the provider it is actually
    /// running, so the label follows the PIN rather than the row: the sentence
    /// names the pill the user can see.
    #[test]
    fn tab_strip_labels_follow_the_running_pin_not_the_row() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "claude")]);
        engine
            .running_provider_pins
            .insert(TabId::new("t2"), ProviderKind::new("codex"));

        assert_eq!(
            engine.tab_prose_label(SessionIdRef::new("s1"), TabIdRef::new("t2")),
            Some("Codex".to_string())
        );
    }

    #[test]
    fn a_refused_promotion_leaves_the_agent_and_the_outgoing_pty_exactly_as_they_were() {
        // Persist-first, proven from the engine side: when the transaction
        // refuses, NOTHING moves. The pointer, the provider mirror and the
        // extras map are untouched, and the outgoing tab's PTY is still running
        // rather than SIGTERMed, because the close never got past the write.
        // The successor is inserted into the in-memory map only, so storage
        // refuses it as a tab it has never heard of.
        let (mut engine, tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = extra_tab("t2", "s1", "codex");
        engine.agent_tabs.insert(TabId::new("t2"), tab);
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));

        let err = engine.close_tab("s1", "s1-slot").unwrap_err();

        assert!(err.to_string().contains("unknown tab"), "err: {err}");
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "s1-slot");
        assert_eq!(
            engine.sessions[0].provider.as_str(),
            "claude",
            "the mirror follows the pointer, and the pointer did not move"
        );
        assert!(
            engine.agent_tabs.contains_key(TabIdRef::new("t2")),
            "the successor is still an extra"
        );
        assert_eq!(
            engine.session_store.load_sessions().unwrap()[0].slot_tab_id,
            "s1-slot"
        );
        assert!(
            engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the outgoing PTY must not have been torn down by a close that failed"
        );
        assert!(
            engine.terminating_ptys.is_empty(),
            "nor SIGTERMed into the terminating set"
        );
    }

    #[test]
    fn close_tab_refuses_any_tab_while_the_agent_is_being_deleted() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine.closing_sessions.insert("s1".to_string());

        let err = engine.close_tab("s1", "s1-slot").unwrap_err();

        assert!(err.to_string().contains("being deleted"), "err: {err}");
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "s1-slot");
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t2")));
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 2);

        // An extra tab is refused the same way: the delete takes it with it.
        let err = engine.close_tab("s1", "t2").unwrap_err();

        assert!(err.to_string().contains("being deleted"), "err: {err}");
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t2")));
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 2);

        // Once the removal worker runs, the agent is in `pending_deletions`
        // alone, and the close is still refused.
        engine.closing_sessions.remove("s1");
        engine.pending_deletions.insert("s1".to_string());
        let err = engine.close_tab("s1", "t2").unwrap_err();
        assert!(err.to_string().contains("being deleted"), "err: {err}");
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t2")));

        // With a followed delete behind it, the refusal names that operation.
        engine.open_operation("op-del", crate::operations::OperationKind::AgentDelete);
        engine
            .operations
            .admit(
                Some("op-del"),
                &[],
                &[crate::operations::Hold::exclusive(InFlightKey::Agent(
                    "s1".to_string(),
                ))],
            )
            .unwrap();
        let err = engine.close_tab("s1", "t2").unwrap_err();
        assert!(err.to_string().contains("op-del"), "err: {err}");
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("t2")));
    }

    #[test]
    fn a_second_promotion_moves_the_slot_again() {
        // The first promotion left a row-backed tab in the slot; closing THAT
        // one must promote again rather than trip over the deleted original.
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "opencode")]);

        engine.close_tab("s1", "s1-slot").expect("first promotion");
        let outcome = engine.close_tab("s1", "t2").expect("second promotion");

        assert_eq!(outcome.promoted.as_deref(), Some(TabIdRef::new("t3")));
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t3");
        assert_eq!(engine.sessions[0].provider.as_str(), "opencode");
        assert!(engine.agent_tabs.is_empty());
        assert_eq!(engine.session_store.count_agent_tabs("s1").unwrap(), 1);
        assert_eq!(engine.tab_ids_for_session("s1"), vec![TabId::new("t3")]);
    }

    /// A focused-tab write still queued when a promotion makes its tab the
    /// slot tab lands after the promotion and does not put the memory back.
    #[test]
    fn a_queued_focus_write_does_not_undo_a_promotion() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        let earlier =
            crate::changes_lane::ticket(&focused_tab_lane(&engine.paths.sessions_db_path)).wait();
        engine.set_last_focused_tab("s1", Some("t2")).unwrap();

        engine.close_tab("s1", "s1-slot").expect("promotion");
        drop(earlier);
        engine.wait_for_focused_tab_writes();

        assert_eq!(
            engine.session_store.load_sessions().unwrap()[0].last_focused_tab,
            None
        );
    }

    /// Quitting waits for a queued focused-tab write, but not forever.
    #[test]
    fn flushing_focused_tab_writes_is_bounded() {
        let (engine, _tmp) = test_engine();
        let held =
            crate::changes_lane::ticket(&focused_tab_lane(&engine.paths.sessions_db_path)).wait();
        assert!(!engine.flush_focused_tab_writes(Duration::from_millis(50)));
        drop(held);
        assert!(engine.flush_focused_tab_writes(Duration::from_secs(5)));
    }

    #[test]
    fn promotion_forgets_a_focus_memory_that_named_the_promoted_tab() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        engine.set_last_focused_tab("s1", Some("t2")).unwrap();

        engine.close_tab("s1", "s1-slot").expect("promotion");
        // The write queued before the promotion lands after it, and must not
        // put back a memory of what is now the slot tab.
        engine.wait_for_focused_tab_writes();

        assert_eq!(
            engine.sessions[0].last_focused_tab, None,
            "the slot tab is remembered as absence, so the memory is retired"
        );
        assert_eq!(
            engine.session_store.load_sessions().unwrap()[0].last_focused_tab,
            None
        );
    }

    #[test]
    fn a_launch_in_flight_for_the_successor_lands_under_the_slot_arm_after_promotion() {
        // The sharpest race: the successor's launch was dispatched while it was
        // still an extra tab, and the promotion lands before the ready event. The
        // handler must re-ask which tab is the slot AT ARRIVAL: judged by the
        // request's stale session snapshot it is an extra tab with no row (its
        // row is the slot row now), and the ghost-launch guard would kill the
        // freshly spawned process.
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let stale = engine.sessions[0].clone();
        let request = engine.build_tab_launch_request(
            TabId::new("t2"),
            Some(ProviderKind::new("codex")),
            stale,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message: "x".into(),
            },
        );

        engine.close_tab("s1", "s1-slot").expect("promotion");
        engine.process_agent_launch_ready(AgentLaunchReadyData {
            spawn_ticket: None,
            request,
            client: spawn_cat(tmp.path()),
        });

        assert!(
            engine.providers.contains_key(TabIdRef::new("t2")),
            "the promoted tab's PTY must survive its own launch completing"
        );
        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Active,
            "the arrival takes the slot-scoped arm, which flips the agent Active"
        );
        assert!(engine.sessions[0].desired_running);
    }

    #[test]
    fn a_launch_failure_for_the_closed_slot_tab_is_dropped_after_promotion() {
        // The mirror image: the launch that fails belongs to the tab that just
        // LEFT the slot. Re-asked at arrival it is neither the slot nor a row, so
        // it is the ghost case and must be silent.
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let stale = engine.sessions[0].clone();
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            stale,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message: "x".into(),
            },
        );

        engine.close_tab("s1", "s1-slot").expect("promotion");
        let (outcome, _) = engine.process_agent_launch_failed(AgentLaunchFailedData {
            request,
            message: "boom".to_string(),
        });

        assert!(matches!(outcome, AgentLaunchFailedOutcome::Silent));
        assert!(
            !engine
                .failed_tab_runs
                .contains_key(TabIdRef::new("s1-slot")),
            "a tab nothing can ask about again must not leave a verdict behind"
        );

        // The same race for a SLOT launch (a start of the agent's first tab):
        // the failure is reported by agent, not by tab, and by the time it
        // lands a promotion has made another tab the slot. The record that
        // follows the tab that failed ends; the one following the promoted
        // tab's own launch is not touched.
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let stale = engine.sessions[0].clone();
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            stale,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Reconnect {
                status_message: "x".into(),
            },
        );
        let policy = crate::operations::OperationPolicy {
            unknown_after: std::time::Duration::from_secs(60),
            retention: std::time::Duration::from_secs(60),
        };
        let now = std::time::Instant::now;
        for (id, tab) in [("op-slot", "s1-slot"), ("op-t2", "t2")] {
            engine.operations.open(
                id,
                crate::operations::OperationKind::TabStart,
                policy,
                now(),
            );
            engine
                .operations
                .await_key(id, &crate::operations::launch_binding_key(tab));
        }
        engine.close_tab("s1", "s1-slot").expect("promotion");
        let (outcome, _) = engine.process_agent_launch_failed(AgentLaunchFailedData {
            request,
            message: "boom".to_string(),
        });
        let _ = engine
            .drive_web_launch_followup(&EventReaction::AgentLaunchFailedView(Box::new(outcome)));
        let op_state = |id: &str| engine.operations.view(id, now()).unwrap().state;
        assert_eq!(
            op_state("op-slot"),
            crate::operations::OperationState::Failed
        );
        assert_eq!(
            op_state("op-t2"),
            crate::operations::OperationState::Running
        );
    }

    #[test]
    fn a_fresh_launch_failing_for_a_promoted_tab_keeps_the_slot_row() {
        // The third arrival race: `create_tab` dispatched t2's very first launch
        // while t2 was still an extra, the user closed the slot tab before the
        // spawn answered, and t2 is the SLOT by the time the failure lands. The
        // fresh-tab row deletion must not run there: it would delete the row the
        // session's pointer now names and leave `slot_tab_id` dangling on disk.
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        let stale = engine.sessions[0].clone();
        let request = engine.build_tab_launch_request(
            TabId::new("t2"),
            Some(ProviderKind::new("codex")),
            stale,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: true,
                status_message: "x".into(),
            },
        );

        let now = std::time::Instant::now;
        engine.operations.open(
            "op-t2",
            crate::operations::OperationKind::TabCreate,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            now(),
        );
        engine.operations.note(
            "op-t2",
            &crate::operations::OperationNotes {
                created: vec!["t2".to_string()],
                ..Default::default()
            },
        );
        engine
            .operations
            .await_key("op-t2", &crate::operations::launch_binding_key("t2"));

        engine.close_tab("s1", "s1-slot").expect("promotion");
        let (outcome, _) = engine.process_agent_launch_failed(AgentLaunchFailedData {
            request,
            message: "boom".to_string(),
        });
        let reaction = EventReaction::AgentLaunchFailedView(Box::new(outcome));
        let _ = engine.drive_web_launch_followup(&reaction);
        let EventReaction::AgentLaunchFailedView(outcome) = reaction else {
            unreachable!("built just above")
        };
        let outcome = *outcome;
        // The tab was created and is still there; only its launch failed.
        let record = engine.operations.view("op-t2", now()).unwrap();
        assert_eq!(record.state, crate::operations::OperationState::Partial);
        assert_eq!(record.created, vec!["t2".to_string()]);

        assert!(
            matches!(outcome, AgentLaunchFailedOutcome::Tab { ref tab_id, .. } if tab_id == "t2"),
            "the failure is real and belongs to the promoted tab"
        );
        let rows: Vec<String> = engine
            .session_store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(
            rows,
            vec!["t2".to_string()],
            "the promoted slot's row must survive its own launch failing"
        );
        assert_eq!(
            engine.session_store.load_sessions().unwrap()[0].slot_tab_id,
            "t2",
            "and the pointer must still name a row that exists"
        );
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t2");
    }

    #[test]
    fn reaping_the_closed_slot_tab_after_a_promotion_leaves_the_session_alone() {
        // The close SIGTERMs the old slot's PTY into the terminating set; its
        // reap arrives later, by which time the tab is neither the slot nor a
        // row. The reap must not mark the agent anything.
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex")]);
        engine.sessions[0].status = SessionStatus::Active;
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));
        engine
            .providers
            .insert(TabId::new("t2"), spawn_cat(tmp.path()));

        engine.close_tab("s1", "s1-slot").expect("promotion");
        assert_eq!(engine.terminating_ptys.len(), 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !engine.terminating_ptys.is_empty() && std::time::Instant::now() < deadline {
            engine.reap_terminating_ptys();
        }
        assert!(engine.terminating_ptys.is_empty(), "the old slot reaped");
        engine.prune_exited_ptys();

        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Active,
            "a reap of the departed tab says nothing about the agent"
        );
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t2");
    }

    #[test]
    fn after_promotion_the_slot_resumes_the_promoted_tabs_provider() {
        // The resume rule is untouched and asked of the tab: the slot's next
        // launch resumes codex because codex started in this worktree and no
        // other live tab owns that conversation.
        let (mut engine, tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "codex")]);
        engine.mark_session_provider_started("s1", &ProviderKind::new("codex"));

        engine.close_tab("s1", "s1-slot").expect("promotion");

        let session = engine.sessions[0].clone();
        assert!(
            engine
                .tab_resume_decision(
                    &session,
                    session.slot_tab_id(),
                    &ProviderKind::new("codex"),
                    crate::model::ConversationStart::Resume
                )
                .is_resume()
        );
        // A live sibling running codex owns that conversation, so the slot's
        // launch is fresh instead.
        engine
            .providers
            .insert(TabId::new("t3"), spawn_cat(tmp.path()));
        assert!(
            !engine
                .tab_resume_decision(
                    &session,
                    session.slot_tab_id(),
                    &ProviderKind::new("codex"),
                    crate::model::ConversationStart::Resume
                )
                .is_resume()
        );
    }

    #[test]
    fn attention_and_streaming_still_roll_up_over_every_tab_after_a_promotion() {
        let (mut engine, _tmp) = test_engine();
        agent_with_tabs(&mut engine, &[("t2", "codex"), ("t3", "claude")]);
        engine.needs_attention.insert(TabId::new("t3"));

        engine.close_tab("s1", "s1-slot").expect("promotion");

        assert!(
            engine.session_needs_attention("s1"),
            "an extra tab's flag still marks the agent"
        );
        engine.needs_attention.remove(TabIdRef::new("t3"));
        engine.needs_attention.insert(TabId::new("t2"));
        assert!(
            engine.session_needs_attention("s1"),
            "and so does the promoted tab's"
        );
    }

    /// An agent whose slot has ALREADY been promoted: a claude tab held the slot
    /// over a codex extra and a claude extra, and closing it moved the slot onto
    /// the codex tab. That leaves the shape every launch path has to get right:
    /// the slot is a ROW-BACKED tab whose id is not the session id, and the
    /// session's provider mirror says codex.
    ///
    /// `worktree` is a directory that exists, because the reconnect and
    /// auto-reopen paths both refuse a vanished one. Both providers have run
    /// here, so a resume decision turns on liveness rather than history.
    fn agent_with_a_promoted_codex_slot(engine: &mut Engine, worktree: &std::path::Path) {
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_string_lossy().to_string();
        session.provider = ProviderKind::new("claude");
        session.started_providers = vec!["claude".into(), "codex".into()];
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        for (i, (id, provider)) in [("t2", "codex"), ("t3", "claude")].iter().enumerate() {
            let mut tab = extra_tab(id, "s1", provider);
            tab.sort_order = i64::try_from(i).expect("tab index fits in i64") + 1;
            engine.session_store.insert_agent_tab(&tab).unwrap();
            engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        }
        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");
        assert_eq!(
            outcome.promoted.as_deref(),
            Some(TabIdRef::new("t2")),
            "fixture precondition: the codex tab is in the slot now"
        );
    }

    #[test]
    fn reconnect_after_a_promotion_launches_the_promoted_slot_tab() {
        // The reconnect path builds its request from the session's POINTER, not
        // from the session id and not from the provider the slot first held:
        // after a promotion it must launch the promoted tab, running the
        // provider that tab was configured for.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch {
                request, resume, ..
            } => {
                assert_eq!(request.tab_id, TabId::new("t2"));
                assert_eq!(request.provider.as_str(), "codex");
                assert!(
                    request.resume,
                    "codex has run in this worktree and no live sibling owns that conversation"
                );
                assert_eq!(resume, request.resume);
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn reconnect_after_a_promotion_starts_fresh_when_a_sibling_owns_codex() {
        // The other half of the resume rule, asked of the PROMOTED tab: a live
        // sibling already owns the codex conversation in this worktree, so the
        // slot's relaunch must start fresh rather than fight it for `--continue`.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        let rival = extra_tab("t4", "s1", "codex");
        engine.session_store.insert_agent_tab(&rival).unwrap();
        engine.agent_tabs.insert(TabId::new("t4"), rival);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("t4")));

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch {
                request, resume, ..
            } => {
                assert_eq!(request.tab_id, TabId::new("t2"));
                assert_eq!(request.provider.as_str(), "codex");
                assert!(!request.resume, "a live codex sibling downgrades to fresh");
                assert_eq!(resume, request.resume);
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    /// A resumed pane clears, relaunches and streams the CLI's own banner, so
    /// the "Resumed ... agent" line is owed to nobody. A pane that comes up
    /// fresh is empty, and only its sentence says why.
    #[test]
    fn a_resumed_reconnect_is_quiet_on_both_surfaces_and_a_fresh_one_is_not() {
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch { request, .. } => {
                assert!(request.resume);
                assert_eq!(
                    request.status_quiet,
                    crate::statusline::QuietSurfaces::BOTH,
                    "a resumed pane relaunches and streams"
                );
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }

        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Force, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch { request, .. } => {
                assert!(!request.resume, "a forced reconnect never resumes");
                assert_eq!(
                    request.status_quiet,
                    crate::statusline::QuietSurfaces::LOUD,
                    "an empty transcript looks like a failure until something says otherwise"
                );
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn a_forced_reconnect_after_a_promotion_targets_the_promoted_slot_tab() {
        // Force is the same path with resume off; it must still tear down and
        // relaunch the tab the pointer names.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        engine
            .providers
            .insert(TabId::new("t2"), spawn_cat(tmp.path()));

        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Force, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch { request, .. } => {
                assert_eq!(request.tab_id, TabId::new("t2"));
                assert_eq!(request.provider.as_str(), "codex");
                assert!(!request.resume, "a forced reconnect never resumes");
                assert!(
                    !engine.providers.contains_key(TabIdRef::new("t2")),
                    "the force teardown cleared the PROMOTED tab's runtime"
                );
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn auto_reopen_after_a_promotion_launches_the_promoted_slot_tab() {
        // The startup sweep hands each candidate session to the same builder
        // both surfaces call, so the eligibility question and the request must
        // both read the pointer: the provider consulted is the slot's.
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        engine
            .projects
            .push(crate::engine::test_support::sample_project("p1", "/tmp/p1"));
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        // A promotion that takes the agent's last live process detaches it and
        // drops the reopen intent, so the startup this fixture stands for is one
        // where the agent was left running and its intent set again.
        engine.sessions[0].desired_running = true;
        engine.sessions[0].auto_reopen_enabled = true;

        let candidates = engine.auto_reopen_candidates();

        assert_eq!(
            candidates.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["s1"]
        );
        let request = engine.build_agent_launch_request(
            candidates[0].clone(),
            crate::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::StartupAutoReopen,
        );
        assert_eq!(request.tab_id, TabId::new("t2"));
        assert_eq!(request.provider.as_str(), "codex");
        assert!(
            request.resume,
            "the reopen resumes the promoted tab's own conversation"
        );
    }

    #[test]
    fn dormant_tab_launch_request_refuses_a_row_backed_slot_tab() {
        // The dormant-tab builder is the EXTRA-tab path: it launches a tab as a
        // `Tab` kind, which never flips the agent's own state. A promoted slot
        // must not come through it, and it cannot: the slot's row is not in the
        // extras map. Both surfaces gate on the slot resolver before calling
        // this (the TUI's activate branch, the web's `launch_agent`), and this is
        // the backstop that makes a missed gate a visible no-op rather than a
        // tab-scoped launch of the agent's own tab.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());

        assert!(
            engine.dormant_tab_launch_request("t2", (24, 80)).is_none(),
            "the promoted slot is not an extra tab"
        );
        let extra = engine
            .dormant_tab_launch_request("t3", (24, 80))
            .expect("the surviving extra still launches through this path");
        assert_eq!(extra.tab_id, TabId::new("t3"));
        assert_eq!(extra.provider.as_str(), "claude");
    }

    #[test]
    fn resume_fallback_retry_after_a_promotion_relaunches_the_slot_as_the_agents_own() {
        // The retry decides slot-ness AT FIRING TIME: the candidate is seeded
        // while t2 is an extra tab and fires once t2 holds the slot, so the
        // relaunch must be the agent's own (a session-slot launch, whose failure
        // detaches the agent) rather than a tab-scoped one.
        //
        // The dispatch is refused on purpose (the agent is mid-deletion), because
        // the refusal is what makes the arm observable: only the session-slot arm
        // marks the agent Detached when its relaunch does not get off the ground.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        engine.sessions[0].status = SessionStatus::Active;
        engine
            .resume_fallback_candidates
            .insert(TabId::new("t2"), std::time::Instant::now());
        engine.closing_sessions.insert("s1".to_string());

        let outcome = engine.retry_resume_fallback("t2", (24, 80), "retrying".to_string().into());

        let ResumeFallbackOutcome::Retried { reaction } = outcome else {
            panic!("expected a Retried outcome");
        };
        match *reaction {
            EventReaction::DispatchAgentLaunchView(view) => {
                assert_eq!(view.tab_id, "t2", "the relaunch targets the promoted tab");
                assert!(!view.launched, "refused: the agent is being deleted");
            }
            _ => panic!("expected a dispatch view"),
        }
        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Detached,
            "a session-slot relaunch that never started detaches the agent"
        );
        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(TabIdRef::new("t2")),
            "the stale resume attempt was torn down"
        );
    }

    #[test]
    fn resume_fallback_retry_for_a_surviving_extra_stays_tab_scoped_after_a_promotion() {
        // The mirror of the test above, and the reason the arm has to be
        // re-decided rather than remembered: the surviving extra is still an
        // extra, so its refused relaunch must say nothing about the agent.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        engine.sessions[0].status = SessionStatus::Active;
        engine
            .resume_fallback_candidates
            .insert(TabId::new("t3"), std::time::Instant::now());
        engine.closing_sessions.insert("s1".to_string());

        let outcome = engine.retry_resume_fallback("t3", (24, 80), "retrying".to_string().into());

        assert!(matches!(outcome, ResumeFallbackOutcome::Retried { .. }));
        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Active,
            "an extra tab's failed relaunch must not detach the agent"
        );
    }

    #[test]
    fn retargeting_a_row_backed_slot_moves_the_promoted_tabs_row_and_the_next_launch() {
        // Provider retarget on a promoted slot: the one write site moves the
        // PROMOTED tab's row and the session mirror together, so the next launch
        // of that tab runs the new provider.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("opencode"))
            .expect("retarget");

        assert_eq!(outcome.previous.as_str(), "codex");
        assert_eq!(engine.sessions[0].provider.as_str(), "opencode");
        let stored_tab_provider = engine
            .session_store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .find(|t| t.id == "t2")
            .expect("the promoted tab's row")
            .provider;
        assert_eq!(
            stored_tab_provider.as_str(),
            "opencode",
            "the retarget wrote the row the pointer names, not a row named after the session"
        );
        match engine
            .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
            .expect("plan")
        {
            ReconnectPlan::Launch { request, .. } => {
                assert_eq!(request.tab_id, TabId::new("t2"));
                assert_eq!(request.provider.as_str(), "opencode");
            }
            other => panic!("expected a Launch plan, got {other:?}"),
        }
    }

    #[test]
    fn retargeting_a_live_row_backed_slot_pins_what_is_actually_running() {
        // The pin rule is unchanged by promotion: while the promoted tab's codex
        // process is alive, every label still says codex, and only the next
        // launch takes the new provider.
        let (mut engine, tmp) = test_engine();
        agent_with_a_promoted_codex_slot(&mut engine, tmp.path());
        engine
            .providers
            .insert(TabId::new("t2"), spawn_cat(tmp.path()));

        let outcome = engine
            .change_agent_provider("s1", &ProviderKind::new("opencode"))
            .expect("retarget");

        assert!(outcome.running, "the promoted tab's PTY is the agent's PTY");
        assert_eq!(
            engine.running_provider_for(&engine.sessions[0]).as_str(),
            "codex",
            "the pin is keyed by the promoted tab id, so the label stays truthful"
        );
    }

    /// Launching an extra tab wakes the AGENT, because a live tab is a live
    /// agent however it was reached, and leaves the auto-reopen intent alone,
    /// because that names which provider the agent comes back as.
    #[test]
    fn extra_tab_launch_ready_wakes_the_agent_without_claiming_its_auto_reopen() {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        // A dormant agent nobody asked to be reopened, which is what an extra
        // tab's launch must leave alone.
        engine.mark_session_desired_running("s1", crate::model::DesiredRunning::Stopped);
        let tab = AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        let session = engine.sessions[0].clone();

        let request = engine.build_tab_launch_request(
            TabId::new("tab-1"),
            Some(ProviderKind::new("codex")),
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message: "x".into(),
            },
        );
        engine.process_agent_launch_ready(AgentLaunchReadyData {
            spawn_ticket: None,
            request,
            client: spawn_cat(tmp.path()),
        });

        // The extra tab's PTY is tracked under its own key...
        assert!(engine.providers.contains_key(TabIdRef::new("tab-1")));
        // ...and the agent it belongs to is visibly running on both surfaces,
        // rather than sitting under Inactive with a live provider in it.
        assert_eq!(engine.sessions[0].status, SessionStatus::Active);
        // The auto-reopen intent stays where it was: only the slot tab moves it.
        assert!(!engine.sessions[0].desired_running);
    }

    #[test]
    fn ghost_extra_tab_launch_is_dropped_when_the_row_is_gone() {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let session = engine.sessions[0].clone();
        // Note: NO agent_tabs row for "tab-1": simulates a close that raced the
        // in-flight launch.
        let request = engine.build_tab_launch_request(
            TabId::new("tab-1"),
            Some(ProviderKind::new("codex")),
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            AgentLaunchKind::Tab {
                is_fresh: false,
                status_message: "x".into(),
            },
        );
        engine.process_agent_launch_ready(AgentLaunchReadyData {
            spawn_ticket: None,
            request,
            client: spawn_cat(tmp.path()),
        });
        // The ghost launch must not resurrect a provider under the dead tab id.
        assert!(!engine.providers.contains_key(TabIdRef::new("tab-1")));
    }

    #[test]
    fn first_live_tab_returns_none_when_every_tab_is_dormant() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = extra_tab("tab-1", "s1", "codex");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        assert_eq!(engine.first_live_tab("s1"), None);
    }

    #[test]
    fn first_live_tab_skips_a_dormant_session_slot_for_a_live_extra_tab() {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = extra_tab("tab-1", "s1", "codex");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        // Session-slot "s1" has no provider; the extra tab does.
        engine
            .providers
            .insert(TabId::new("tab-1"), spawn_cat(tmp.path()));

        assert_eq!(engine.first_live_tab("s1"), Some("tab-1".to_string()));
    }

    #[test]
    fn first_live_tab_prefers_session_slot_when_it_is_live() {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = extra_tab("tab-1", "s1", "codex");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(tmp.path()));
        engine
            .providers
            .insert(TabId::new("tab-1"), spawn_cat(tmp.path()));

        assert_eq!(engine.first_live_tab("s1"), Some("s1-slot".to_string()));
    }

    #[test]
    fn first_live_tab_honors_sort_order_among_live_extras() {
        let (mut engine, tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let mut earlier = extra_tab("tab-2", "s1", "codex");
        earlier.sort_order = 2;
        let mut later = extra_tab("tab-1", "s1", "codex");
        later.sort_order = 1;
        engine
            .agent_tabs
            .insert(TabId::new(earlier.id.clone()), earlier);
        engine
            .agent_tabs
            .insert(TabId::new(later.id.clone()), later);
        // Both are live; the lower sort_order ("tab-1") should win, not
        // insertion/HashMap order.
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(tmp.path()));
        engine
            .providers
            .insert(TabId::new("tab-1"), spawn_cat(tmp.path()));

        assert_eq!(engine.first_live_tab("s1"), Some("tab-1".to_string()));
    }

    #[test]
    fn first_live_tab_counts_an_in_flight_launch_as_live() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        let tab = extra_tab("tab-1", "s1", "codex");
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-1")));

        assert_eq!(engine.first_live_tab("s1"), Some("tab-1".to_string()));
    }
}

#[cfg(test)]
mod resource_monitor_targets_tests {
    use super::*;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::model::{AgentTab, CompanionTerminal};
    use crate::pty::PtyClient;
    use crate::worker::ResourceKind;

    fn spawn_cat(cwd: &std::path::Path) -> PtyClient {
        PtyClient::spawn_with_env("cat", &[], cwd, 24, 80, 1000, &[]).expect("spawn cat")
    }

    #[test]
    fn resource_monitor_targets_is_empty_with_no_live_ptys() {
        let (engine, _tmp) = test_engine();
        assert!(
            engine.resource_monitor_targets().is_empty(),
            "no providers and no terminals means nothing to sample"
        );
    }

    #[test]
    fn resource_targets_include_project_terminals() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal_id, _label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("create project terminal");

        let targets = engine.resource_monitor_targets();
        assert_eq!(targets.len(), 1, "the project terminal must be sampled");
        assert_eq!(targets[0].id, terminal_id);
        assert_eq!(targets[0].kind, ResourceKind::Terminal);
    }

    /// `has_active_processes` picks the changed-files poll cadence, and both
    /// surfaces now keep it through this one method. Provider tabs and companion
    /// terminals both count: a workspace with only a terminal open is still busy.
    #[test]
    fn sync_has_active_processes_counts_tabs_and_terminals() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");

        engine.sync_has_active_processes();
        assert_eq!(engine.running_process_count(), 0);
        assert!(!engine.has_active_processes.load(Ordering::Relaxed));

        engine.companion_terminals.insert(
            "term-1".to_string(),
            CompanionTerminal {
                owner: crate::model::TerminalOwner::Standalone,
                label: "shell".to_string(),
                foreground_cmd: None,
                client: spawn_cat(worktree.path()),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        engine.sync_has_active_processes();
        assert_eq!(engine.running_process_count(), 1);
        assert!(engine.has_active_processes.load(Ordering::Relaxed));

        engine
            .providers
            .insert(TabId::new("s1"), spawn_cat(worktree.path()));
        engine.sync_has_active_processes();
        assert_eq!(engine.running_process_count(), 2);

        engine.providers.clear();
        engine.companion_terminals.clear();
        engine.sync_has_active_processes();
        assert!(
            !engine.has_active_processes.load(Ordering::Relaxed),
            "the flag must fall back once the last PTY is gone"
        );
    }

    #[test]
    fn resource_monitor_targets_labels_agent_tabs_and_terminals_with_ids() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        session.title = Some("fix-auth".to_string());
        engine.sessions.push(session);

        // The session-slot tab plus one extra tab.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine.agent_tabs.insert(
            TabId::new("tab-2"),
            AgentTab {
                id: "tab-2".to_string(),
                session_id: "s1".to_string(),
                provider: ProviderKind::new("codex"),
                sort_order: 1,
                created_at: Utc::now(),
            },
        );
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));
        engine.companion_terminals.insert(
            "term-1".to_string(),
            CompanionTerminal {
                owner: crate::model::TerminalOwner::Session("s1".to_string()),
                label: "dev server".to_string(),
                foreground_cmd: Some("npm".to_string()),
                client: spawn_cat(worktree.path()),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        let targets = engine.resource_monitor_targets();
        assert_eq!(targets.len(), 3, "two tabs and one terminal");

        // Every target carries the id the UI joins on, not just a label.
        let slot = targets
            .iter()
            .find(|t| t.id == "s1-slot")
            .expect("the session-slot tab is a target keyed by its own tab id");
        assert_eq!(slot.kind, ResourceKind::Agent);
        assert!(slot.label.contains("fix-auth"), "label: {}", slot.label);
        assert!(slot.pid > 0);

        let extra = targets
            .iter()
            .find(|t| t.id == "tab-2")
            .expect("the extra tab is a target keyed by tab id");
        assert_eq!(extra.kind, ResourceKind::Agent);
        assert!(extra.label.contains("codex"), "label: {}", extra.label);

        let terminal = targets
            .iter()
            .find(|t| t.id == "term-1")
            .expect("the companion terminal is a target keyed by terminal id");
        assert_eq!(terminal.kind, ResourceKind::Terminal);
        assert!(
            terminal.label.contains("dev server"),
            "label: {}",
            terminal.label
        );
    }

    #[test]
    fn collect_resource_stats_marks_kinds_and_ids() {
        let mut collector = crate::resource_stats::ResourceCollector::new();
        let (rows, _) = collector.sample(&[ResourceTarget {
            id: "term-1".to_string(),
            kind: ResourceKind::Terminal,
            label: "Terminal (npm): dev server".to_string(),
            pid: std::process::id(),
        }]);

        let dux = rows
            .iter()
            .find(|r| r.kind == ResourceKind::Dux)
            .expect("the dux row is always present");
        assert_eq!(dux.id, None, "the dux row has no spine identity");

        let target = rows
            .iter()
            .find(|r| r.kind == ResourceKind::Terminal)
            .expect("the target row keeps its kind");
        assert_eq!(
            target.id.as_deref(),
            Some("term-1"),
            "the target row carries the id the UI joins on"
        );

        let total = rows
            .iter()
            .find(|r| r.kind == ResourceKind::Total)
            .expect("the total row is always last");
        assert_eq!(total.id, None, "the total row has no spine identity");
        assert_eq!(
            rows.last().map(|r| r.kind),
            Some(ResourceKind::Total),
            "the total row is pinned last"
        );
    }

    #[test]
    fn collect_resource_stats_with_empty_targets_returns_dux_and_total_only() {
        let mut collector = crate::resource_stats::ResourceCollector::new();
        let (rows, _) = collector.sample(&Vec::new());
        let kinds: Vec<ResourceKind> = rows.iter().map(|r| r.kind).collect();
        assert_eq!(kinds, vec![ResourceKind::Dux, ResourceKind::Total]);
    }
}

#[cfg(test)]
mod pr_pause_notice_tests {
    use super::{PR_HARD_FAILURE_BACKOFF_SECS, PR_RATE_LIMIT_BACKOFF_SECS, pr_pause_notice};
    use crate::gh::{HostSignal, RateLimitInfo};
    use crate::statusline::StatusTone;
    use chrono::Utc;
    use std::time::Duration;

    fn signal(host: &str) -> HostSignal {
        HostSignal {
            host: host.to_string(),
            rate: None,
            hard_failed: false,
            rate_limited: false,
        }
    }

    #[test]
    fn a_healthy_host_pauses_nothing() {
        assert_eq!(pr_pause_notice(&signal("github.com"), Utc::now()), None);
    }

    /// Budgeting is not failing: the points-limit pause is an info, and it says
    /// when the checks come back.
    #[test]
    fn nearly_used_up_points_pause_as_an_info_until_the_reset() {
        let now = Utc::now();
        let mut sig = signal("github.com");
        sig.rate = Some(RateLimitInfo {
            remaining: 5,
            reset_at: Some(now + chrono::Duration::seconds(120)),
            cost: None,
        });
        let notice = pr_pause_notice(&sig, now).expect("a pause");
        assert_eq!(notice.tone, StatusTone::Info);
        assert_eq!(notice.pause, Duration::from_secs(120));
        assert!(notice.message.contains("nearly used up (5 points left)"));
        assert!(notice.message.contains("resume automatically around"));
    }

    /// Being rate-limited means pull-request state stopped updating, which is a
    /// warning on both surfaces, not a green tick.
    #[test]
    fn rate_limiting_is_a_warning() {
        let mut sig = signal("github.com");
        sig.rate_limited = true;
        let notice = pr_pause_notice(&sig, Utc::now()).expect("a pause");
        assert_eq!(notice.tone, StatusTone::Warning);
        assert_eq!(
            notice.pause,
            Duration::from_secs(PR_RATE_LIMIT_BACKOFF_SECS)
        );
        assert!(
            notice
                .message
                .starts_with("GitHub is rate-limiting API requests on github.com.")
        );
    }

    /// A host dux cannot reach is a warning, and the sentence carries no
    /// markup: toasts and the status line show it verbatim, so a backtick would
    /// be printed rather than rendered.
    #[test]
    fn an_unreachable_host_is_a_warning_with_no_markup() {
        let mut sig = signal("ghe.example.com");
        sig.hard_failed = true;
        let notice = pr_pause_notice(&sig, Utc::now()).expect("a pause");
        assert_eq!(notice.tone, StatusTone::Warning);
        assert_eq!(
            notice.pause,
            Duration::from_secs(PR_HARD_FAILURE_BACKOFF_SECS)
        );
        assert_eq!(
            notice.message,
            "dux could not reach GitHub for PR status on ghe.example.com (a network or gh error); \
             it will retry shortly."
        );
        assert!(!notice.message.contains('`'));
    }

    /// Rate-limiting outranks a hard failure on the same host, and the points
    /// budget outranks both.
    #[test]
    fn the_points_budget_outranks_rate_limiting_which_outranks_a_hard_failure() {
        let now = Utc::now();
        let mut sig = signal("github.com");
        sig.hard_failed = true;
        sig.rate_limited = true;
        assert!(
            pr_pause_notice(&sig, now)
                .unwrap()
                .message
                .starts_with("GitHub is rate-limiting")
        );
        sig.rate = Some(RateLimitInfo {
            remaining: 1,
            reset_at: None,
            cost: None,
        });
        assert!(
            pr_pause_notice(&sig, now)
                .unwrap()
                .message
                .starts_with("GitHub's API rate limit")
        );
    }
}
