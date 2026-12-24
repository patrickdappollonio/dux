//! The engine runs on its own thread, being `!Send`. Async code talks to it
//! through [`EngineHandle`]: requests over a bounded channel, replies over oneshots.

#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dux_core::config::{
    server_bind_setting_names, server_log_file_setting_names, server_log_file_settings_changed,
    server_log_viewer_settings_changed,
};
use dux_core::config_reload_status::ConfigReloadOutcome;
use dux_core::engine::tab_status::TabStatus;
use dux_core::engine::{
    Command, Engine, EventReaction, InFlightKey, ProjectPersistenceView, PrunedPtyKind,
};
use dux_core::hints::TeachingHint;
use dux_core::ids::{TabId, TabIdRef};
use dux_core::model::{TerminalOwner, TerminalRoute};
use dux_core::operations::{OperationKind, OperationView};
use dux_core::pty::{PtyClient, PtyViewerGuard};
use dux_core::status_text::StatusText;
use dux_core::statusline::{
    Generation, KeyedStatusController, KeyedWireStatus, QuietSurfaces, StatusScope, StatusTone,
};
use dux_core::wire::{WireCommand, WireCommandOutcome, WireStatus};
use dux_core::worker::AgentLaunchRequest;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::pty_owners::PtySizeOwners;
use crate::row_asker::RowAsker;
use dux_core::engine::RowChange;
use dux_core::pty_owners::OwnerRecord;

/// A PTY subscription: an RAII unsubscribe guard, an initial repaint snapshot,
/// and the live byte stream the caller forwards. Drop the guard to detach.
pub type PtySubscription = (PtyViewerGuard, Vec<u8>, std::sync::mpsc::Receiver<Vec<u8>>);

/// Which half of the projects/sessions spine changed since the last tick, which
/// the web forwarder turns into a coarse `projects.changed` or `sessions.changed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpineChange {
    Projects,
    Sessions,
}

/// What the worktree manager's listing needs for one project: the classification
/// inputs, and the folders something dux started is still running in.
pub(crate) struct ProjectWorktreeInputs {
    pub(crate) project: dux_core::model::Project,
    pub(crate) paths: dux_core::config::DuxPaths,
    pub(crate) sessions: Vec<dux_core::model::AgentSession>,
    pub(crate) projects: Vec<dux_core::model::Project>,
    pub(crate) busy: Vec<dux_core::worktree_manager::BusyFolder>,
}

/// What a delete of one project needs, read in one turn of the engine: the
/// inputs to classify its agents' worktrees, and to plan their branches.
pub(crate) struct ProjectDeleteInputs {
    pub(crate) worktrees: ProjectWorktreeInputs,
    pub(crate) branches: dux_core::branch_history::ProjectDeleteBranches,
}

/// A request to follow a tab or terminal change as an operation, its id minted
/// before dispatch so the record exists before anything the change raises.
pub(crate) struct OperationTicket {
    pub(crate) id: String,
    pub(crate) kind: OperationKind,
    pub(crate) record: Arc<std::sync::OnceLock<OperationView>>,
}

impl OperationTicket {
    pub(crate) fn new(kind: OperationKind) -> Self {
        Self {
            id: dux_core::operations::mint_operation_id(),
            kind,
            record: Arc::default(),
        }
    }

    /// Leave the record as it stands for the route that sent this ticket.
    fn hand_back(&self, engine: &Engine) {
        if let Some(record) = engine.operations.peek(&self.id, Instant::now()) {
            let _ = self.record.set(record);
        }
    }
}

/// A change covered by an operation record, and whether the client asked to
/// follow it. With no kind it is the attachment policy alone.
#[derive(Clone, Debug)]
pub(crate) struct Followed {
    pub(crate) kind: Option<OperationKind>,
    pub(crate) answered: bool,
    /// Go ahead over somebody else's attachment to what the change would end;
    /// only that refusal is skipped.
    pub(crate) force_connected: bool,
    /// With `force_connected`: go ahead only over these blockers, the ones the
    /// asking dialog showed. `None` goes ahead over everybody.
    pub(crate) accepted_connected: Option<std::collections::BTreeSet<String>>,
    /// The browser tab asking, exempt from its own attachments. `None` exempts
    /// nobody.
    pub(crate) requester: Option<String>,
    /// Keep the record at least until then, from the moment it opens.
    pub(crate) keep_until: Option<std::time::Instant>,
}

/// Why the engine refused or failed a dispatched change: its sentence and the
/// reason a route answers it by, with what that reason carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WireError {
    pub(crate) message: String,
    /// The parts `message` was built from when it names things, so the browser
    /// draws each name as a chip.
    pub(crate) segments: Option<Box<[dux_core::prose::ProseSegment]>>,
    pub(crate) reason: dux_core::answer::Reason,
    /// What kind of thing the reason is about, when it names one.
    pub(crate) subject: Option<dux_core::answer::Subject>,
    /// The request field to blame, when one is.
    pub(crate) field: Option<String>,
    /// The operation record the refusal names: the one in the way, or the one a
    /// half-saved change ended.
    pub(crate) operation: Option<String>,
    /// Who is attached to what the change would end.
    pub(crate) attached: Option<Vec<dux_core::attachments::Blocker>>,
}

impl WireError {
    /// The refusal an engine error is answered with, its reason read from its type.
    pub(crate) fn of(error: &anyhow::Error) -> Self {
        let reasoned = dux_core::answer::reason_of(error);
        Self {
            message: error.to_string(),
            segments: reasoned.segments.map(Vec::into_boxed_slice),
            reason: reasoned.reason,
            subject: reasoned.subject,
            field: reasoned.field,
            operation: reasoned.operation,
            attached: (reasoned.reason == dux_core::answer::Reason::Attached)
                .then_some(reasoned.blockers),
        }
    }

    /// dux's own failure, said in `message`.
    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self {
            reason: dux_core::answer::Reason::Failed,
            ..Self::from(message.into())
        }
    }

    /// The refusal as prose, keeping the names it was built with so a surface
    /// draws them as chips.
    fn prose(&self) -> dux_core::prose::Prose {
        match &self.segments {
            Some(segments) => dux_core::prose::Prose::from_segments(segments.iter().cloned()),
            None => dux_core::prose::Prose::new().text(&self.message),
        }
    }
}

impl From<String> for WireError {
    /// A refusal the engine gave only as a sentence.
    fn from(message: String) -> Self {
        Self {
            message,
            segments: None,
            reason: dux_core::answer::Reason::Refused,
            subject: None,
            field: None,
            operation: None,
            attached: None,
        }
    }
}

/// Everything the pull-request reference resolver reads from the engine.
pub(crate) struct PullRequestResolutionInputs {
    pub(crate) projects: Vec<dux_core::model::Project>,
    pub(crate) policy: dux_core::gh::GithubHostPolicy,
    /// Each signed-in host's git protocol, for the clone address.
    pub(crate) protocols: std::collections::BTreeMap<String, dux_core::gh::GitProtocol>,
    /// The program the pull request lookup runs: `gh`, or a test's stand-in.
    pub(crate) gh_program: std::ffi::OsString,
    pub(crate) github_integration: dux_core::engine::GithubIntegration,
    pub(crate) gh_status: dux_core::model::GhStatus,
    /// Where managed worktrees live, which decides what name a review copy
    /// can take.
    pub(crate) worktrees_root: std::path::PathBuf,
}

/// Where a dropped file is saved: `None` when nothing answers to the pane, the sentence
/// saying why when the agent behind it has its directory out of reach.
pub(crate) type DropDestination =
    Result<Option<dux_core::file_drop::FileDropDestination>, dux_core::prose::Prose>;

/// One unit of work for the engine thread.
pub(crate) enum EngineRequest {
    ApplyWire(
        WireCommand,
        oneshot::Sender<Result<WireCommandOutcome, WireError>>,
        /// Audience for any statuses this command mints; `All` broadcasts.
        StatusScope,
        /// How a route covers the change with an operation record, if at all.
        Option<Followed>,
        /// Who the command is judged as when it would change a driven row.
        RowAsker,
    ),
    /// Reload `config.toml` after dux wrote it itself, as `ApplyWire` with
    /// `ReloadConfig` does, but as dux's own reload, which is not announced.
    ReloadAfterOwnConfigWrite(oneshot::Sender<Result<WireCommandOutcome, WireError>>),
    /// Save one project setting through the project-persistence worker, and
    /// answer once the write completed and `config.toml` was updated after it.
    SaveProjectSetting(
        WireCommand,
        StatusScope,
        oneshot::Sender<Result<(), ProjectSaveFailure>>,
    ),
    /// A status from a non-engine producer, broadcast through the shared status
    /// controller so it auto-clears like an engine-originated one.
    EmitStatus(WireStatus),
    /// Dismiss a keyed status without replacing it; an error still posts a real
    /// final on the same key.
    ClearStatus(String),
    /// Hand over the bad finals raised while no browser was connected, and forget
    /// them, so only the first page to open learns them.
    TakeLateStatusFinals(oneshot::Sender<Vec<KeyedWireStatus>>),
    /// How many of those are waiting right now, without taking them.
    LateStatusFinalsWaiting(oneshot::Sender<usize>),
    /// Subscribe to a tab's PTY, launching it when dormant. Only a pane on screen
    /// counts as looking at the tab, and the asker is the page the socket names.
    SubscribePty(
        String,
        PaneVisibility,
        RowAsker,
        oneshot::Sender<Result<PtySubscription, String>>,
    ),
    /// A pane mounted off screen came on screen: the same "looking at it" as a
    /// subscribe from a pane on screen. An id naming no agent tab is a no-op.
    PtyShown(String),
    WritePty(String, Vec<u8>),
    /// Resize a PTY: id, rows, cols, and the apply-order seq the owners lock
    /// stamped, which drops a resize a newer claim has overtaken.
    ResizePty(String, u16, u16, u64),
    /// Read a live PTY's current grid as `(rows, cols)`, `None` when the id names
    /// nothing running. The PTY socket asks once per attach for its handshake.
    PtyGridSize(String, oneshot::Sender<Option<(u16, u16)>>),
    /// A "user is looking at this tab" ping from a foregrounded browser terminal.
    /// A stale id naming no real tab is a harmless no-op.
    NoteViewed(String),
    /// Subscribe to an existing companion terminal (no launch; replies immediately).
    SubscribeTerminal(String, oneshot::Sender<Result<PtySubscription, String>>),
    /// Create a companion terminal for a session, replying `(terminal_id, label)`.
    CreateTerminal(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), WireError>>,
    ),
    /// Create a project terminal for a project (a plain shell at the project's
    /// repo root with no agent attached), replying `(terminal_id, label)`.
    CreateProjectTerminal(
        String,
        Option<OperationTicket>,
        oneshot::Sender<Result<(String, String), WireError>>,
    ),
    /// Create a standalone terminal (a plain shell in the user's home directory),
    /// replying `(terminal_id, label)`. It carries no owner id.
    CreateStandaloneTerminal(
        Option<OperationTicket>,
        oneshot::Sender<Result<(String, String), WireError>>,
    ),
    /// Add a terminal as the last tab of a row of project or standalone terminals,
    /// by row id, replying `(terminal_id, label)`.
    CreateTerminalRowTab(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), WireError>>,
    ),
    /// The id of the row a project or standalone terminal is a tab of, `None`
    /// for an agent's terminal and an unknown id.
    TerminalRowOf(String, oneshot::Sender<Option<String>>),
    /// Whether a row of project or standalone terminals with this id is open.
    TerminalRowOpen(String, oneshot::Sender<bool>),
    /// Resolve the owner of a companion terminal, or `None` for an unknown id, so
    /// the nested sockets and routes can check a `:tid` against its path owner.
    TerminalOwnerOf(String, oneshot::Sender<Option<TerminalOwner>>),
    /// A terminal's owner paired with the absolute directory it was spawned in,
    /// which is the root a terminal-rooted editor serves from.
    TerminalRoot(
        String,
        oneshot::Sender<Option<(TerminalOwner, std::path::PathBuf)>>,
    ),
    /// Create an extra tab for a session running the given provider (or the
    /// project default), replying `(tab_id, provider)` before the launch runs.
    CreateAgentTab(
        String,
        Option<String>,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), WireError>>,
    ),
    /// Start a dormant tab explicitly, the one launch path past a recorded failure
    /// verdict, which dispatching clears. Already running is `Ok`.
    StartAgentTab(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(), WireError>>,
    ),
    /// Ask whether the asker may make a change the web layer carries out itself: `Err`
    /// is the refusal, `Ok` the folders a write must still be checked against.
    AdmitRowChange(
        RowChange,
        RowAsker,
        oneshot::Sender<Result<dux_core::engine::DrivenFolders, dux_core::engine::RowDriven>>,
    ),
    /// Resolve the owning session id of an extra tab, or `None` when the tab is
    /// unknown or is a session's first tab, whose owner is the session pointer.
    TabSession(String, oneshot::Sender<Option<String>>),
    /// What a terminal or tab a person closed was, while its program has not
    /// exited yet; `None` for any other id. Only a close route asks it.
    ClosingState(
        String,
        oneshot::Sender<Option<dux_core::engine::ClosingShell>>,
    ),
    /// Resolve an agent's session-slot tab id (the PTY key of its first tab), or
    /// `None` when the session id names no agent.
    SlotTabId(String, oneshot::Sender<Option<String>>),
    /// The create-agent branch preflight for `(project_id, name)`: fresh or an
    /// existing branch. `None` means the project is unknown.
    CreateAgentBranchPlan(
        String,
        String,
        oneshot::Sender<Option<dux_core::git::CreateAgentBranchPlan>>,
    ),
    /// Resolve a session's worktree path (instant lookup; diff I/O happens
    /// off-thread in the server handler).
    SessionWorktree(String, oneshot::Sender<Option<String>>),
    /// What the delete dialog needs to ask git about the branch it offers to
    /// remove. `None` for a standalone agent or an orphaned session.
    SessionBranchDeleteInputs(
        String,
        oneshot::Sender<Option<dux_core::engine::BranchDeleteInputs>>,
    ),
    /// The worktree and branch the rename dialog asks git about to know whether the
    /// branch was pushed. `None` for a standalone agent.
    RenamePushedProbe(
        String,
        oneshot::Sender<Option<dux_core::engine::PushedProbe>>,
    ),
    /// A standalone agent's folder and whether dux created it (instant lookup;
    /// the file count runs off-thread in the handler).
    StandaloneFolder(String, oneshot::Sender<StandaloneFolderAnswer>),
    /// Folders dux created for standalone agents, for editor mark protection.
    DuxCreatedStandaloneFolders(oneshot::Sender<Vec<std::path::PathBuf>>),
    /// What the name step needs to know whether a create in a new folder would
    /// refuse a name.
    NewFolderLookup(
        String,
        oneshot::Sender<dux_core::agent_job::NewFolderLookup>,
    ),
    /// What git dux may do for one agent: the directory, whether the changes panel
    /// works, and whether branch features exist there. `None` = unknown session.
    SessionGitAccess(
        String,
        oneshot::Sender<Option<dux_core::engine::SessionGitAccess>>,
    ),
    /// Managed working-copy paths and current verdicts for the given session ids.
    ManagedWorkingCopies(
        Vec<String>,
        oneshot::Sender<Vec<(String, std::path::PathBuf, dux_core::git::FolderRepoStatus)>>,
    ),
    /// Record an existence-check verdict for a managed working copy, from a
    /// look that began at the instant given.
    RecordManagedWorktreeStatus(
        String,
        dux_core::git::FolderRepoStatus,
        std::time::Instant,
        oneshot::Sender<bool>,
    ),
    /// Record a live repository verdict for a standalone folder, from a look
    /// that began at the instant given.
    RecordFolderRepoStatus(
        String,
        dux_core::git::FolderRepoStatus,
        std::time::Instant,
        oneshot::Sender<bool>,
    ),
    /// The sentence a route owes before it touches an agent's directory, or `None`
    /// when the directory is in reach.
    SessionOutOfReachReason(String, oneshot::Sender<Option<dux_core::prose::Prose>>),
    /// What a changed-files read answered for one agent: `None` for a success,
    /// `Some(message)` for a failure, which the engine turns into a status.
    NoteChangedFilesOutcome(String, dux_core::changes_status::ReadOutcome),
    /// Branches a delete dialog's offer found in an agent's HEAD reflog beyond its
    /// recorded list, for the delete that follows to decide over too.
    RecordOfferedBranches(String, Vec<dux_core::branch_history::SeenBranch>),
    /// A status a web-side producer owes to both surfaces, put on the engine's
    /// worker lane rather than the web's broadcast.
    PostStatus(dux_core::engine::StatusUpdate),
    /// The runtime PTY key a pane's addressed id names, resolving a slot tab's bare
    /// per-agent spelling. `None` when nothing answers to the id.
    PtyKeyForPaneId(String, oneshot::Sender<Option<String>>),
    /// Where a file dropped onto the pane showing this pty id should be saved,
    /// resolved for a terminal, an agent's first tab, or an extra tab, or why it
    /// is not saved for the agent behind it.
    FileDropDestination(String, oneshot::Sender<DropDestination>),
    /// Where a file dropped onto the editor's file tree should be saved: the
    /// root-relative directory, inside that editor's root, or why it is not
    /// saved for the agent behind it.
    FileDropTreeDestination(String, String, oneshot::Sender<DropDestination>),
    /// The agent pane a drop on this pty id could affect: its session id and its
    /// worktree. `None` when no agent is behind the pane.
    FileDropRefreshTarget(
        String,
        oneshot::Sender<Option<(String, std::path::PathBuf)>>,
    ),
    /// Resolve a project's repo-root path, so a project route can 404 an unknown
    /// project before acting.
    ProjectPath(String, oneshot::Sender<Option<String>>),
    /// Snapshot the live process trees the resource monitor should sample: every
    /// live agent tab and companion terminal, with its spine id and root pid.
    ResourceTargets(oneshot::Sender<Vec<dux_core::worker::ResourceTarget>>),
    /// The build- and config-static bootstrap projection for `GET /api/v1/bootstrap`,
    /// which clients refetch on a `config.changed` event.
    Bootstrap(oneshot::Sender<dux_core::viewmodel::BootstrapView>),
    /// Snapshot the running providers configuration, shipped defaults, usage,
    /// and save version for `GET /api/v1/providers`.
    Providers(oneshot::Sender<dux_core::viewmodel::ProvidersView>),
    /// The spine behind the thin per-resource reads, refetched on a change event.
    /// The whole-spine read uses [`EngineRequest::SpineJson`] instead.
    Spine(oneshot::Sender<dux_core::viewmodel::SpineView>),
    /// The pre-serialized whole-spine JSON for `GET /api/v1/workspace`, from the
    /// loop's cache, so a fetched body and a pushed frame are the same bytes.
    SpineJson(oneshot::Sender<String>),
    /// One session with its terminals for `GET /api/v1/sessions/:id`; the inner
    /// `None` means an unknown id, which the handler turns into a 404.
    Session(String, oneshot::Sender<Option<SessionRead>>),
    /// Pin a pull request to a session from a raw typed reference; the reply
    /// carries the record that follows it, `None` when that record cannot be
    /// found, and the outcome rides the status stream.
    AttachPullRequest(
        String,
        String,
        StatusScope,
        oneshot::Sender<Result<Option<OperationView>, WireError>>,
    ),
    /// The branch list behind the Pull requests views: every branch the
    /// agent's worktree has been on, with its pull requests. Read-only.
    PullRequestBranches(
        String,
        oneshot::Sender<Result<dux_core::viewmodel::PrBranchesView, WireError>>,
    ),
    /// Bump and return the next monotonic changed-files revision for a session; the
    /// counter is persisted, so it never resets across restarts.
    NextChangesRev(String, oneshot::Sender<u64>),
    /// A CLI hook's report of the conversation its tab shows, posted over the control
    /// socket; nothing answers it, so the hook never waits for the engine to judge it.
    ConversationReport(Box<dux_core::conversation::report::SocketReport>),
    /// The configured preferred editor name for the "open in editor" action; the
    /// detect and launch I/O runs off-thread in the server handler.
    EditorDefault(oneshot::Sender<String>),
    /// The directory the add-project picker opens at, from `defaults.start_directory`
    /// in the live config; the listing runs off-thread in the browse handler.
    BrowseStartDir(oneshot::Sender<String>),
    /// Whether a create from the dialog fetches the leading branch first, from
    /// `defaults.pull_before_creating_agent_by_default` in the live config.
    PullBeforeCreate(oneshot::Sender<bool>),
    /// What the New standalone agent picker's project shortcuts are built from: the
    /// projects and every agent's directory.
    StandaloneShortcutInputs(oneshot::Sender<dux_core::standalone_shortcuts::ShortcutInputs>),
    /// Ask the engine to recompute a worktree's changed-files lists after an HTTP
    /// git mutation; the result flows back through `ChangedFilesReady`.
    RefreshChangedFiles(String),
    /// The inputs for classifying a project's managed worktrees. `None` when the
    /// project id is unknown; the git classification runs off-thread.
    ProjectWorktreeInputs(String, oneshot::Sender<Option<ProjectWorktreeInputs>>),
    /// What a delete of the project needs to classify its agents' worktrees
    /// and plan their branches, for git to be asked off-thread. `None` when the
    /// project id is unknown.
    ProjectDeleteInputs(String, oneshot::Sender<Option<ProjectDeleteInputs>>),
    /// The refusal a wire command would meet at admission now, so a route answers it
    /// before running slow checks.
    WireAdmissionRefusal(
        Box<WireCommand>,
        oneshot::Sender<Option<dux_core::operations::InTheWay>>,
    ),
    /// Decide a worktree-manager removal against the engine's live state and announce
    /// it. `None` when the project id is unknown; the slow checks run off-thread.
    AdmitManagerRemoval {
        project_id: String,
        path: std::path::PathBuf,
        asked: dux_core::worktree_manager::RemovalAsked,
        reply: oneshot::Sender<Option<dux_core::worktree_manager::RemovalAdmission>>,
    },
    /// Admit a Delete folder request for a left-over worktree folder against live
    /// state; the checks and the delete run in the handler, off-thread.
    AdmitLeftoverRemoval {
        project_id: String,
        path: std::path::PathBuf,
        delete_branches: Vec<String>,
        reply: oneshot::Sender<Option<dux_core::leftover_folders::LeftoverAdmission>>,
    },
    /// What stands in the way of deleting or moving `path` and everything under it;
    /// the blocking part runs off the engine loop.
    DestructiveCheck(
        std::path::PathBuf,
        oneshot::Sender<dux_core::engine::DestructiveCheck>,
    ),
    /// Everything the pull-request reference resolver needs, fetched per request
    /// and never cached because an address or a project path can change.
    PullRequestResolutionInputs(oneshot::Sender<PullRequestResolutionInputs>),
    /// A session's startup-command-log context, `(dux paths, project_id)`, for a GET
    /// handler to read its logs off-thread. `None` when the session id is unknown,
    /// and the project id is `None` for a standalone agent.
    SessionStartupLogContext(
        String,
        oneshot::Sender<Option<(dux_core::config::DuxPaths, Option<String>)>>,
    ),
    /// A project's startup-command-log context: the dux paths, once the project id is
    /// confirmed to exist. `None` makes the GET 404 rather than list nothing.
    ProjectStartupLogContext(String, oneshot::Sender<Option<dux_core::config::DuxPaths>>),
    /// The raw `config.toml` text for the config editor, or a plain render when the
    /// file does not exist. Any other read error is an `Err`.
    ReadRawConfig(oneshot::Sender<Result<RawConfig, String>>),
    /// Validate and write raw `config.toml` text verbatim; the caller adopts it
    /// through a config reload.
    WriteRawConfig(
        String,
        Option<String>,
        oneshot::Sender<Result<(), RawWriteError>>,
    ),
    /// Everything `dux_core::first_load::plan` needs, in one round trip because the
    /// engine is the store's only reader.
    FirstLoadInputs(oneshot::Sender<FirstLoadInputs>),
    /// Record the running version as seen, which makes a dismissal shared: the TUI
    /// reads the same row.
    MarkVersionSeen(String, oneshot::Sender<Result<(), String>>),
    /// Whether a teaching hint may show now under `ui.hint_toast_limit`; a yes
    /// is counted as a showing.
    ClaimHint(TeachingHint, oneshot::Sender<Result<bool, String>>),
    /// Forget every teaching hint's count.
    ResetHints(oneshot::Sender<Result<(), String>>),
    /// SIGTERM every running PTY so CLIs can save state, then stop the engine thread
    /// and reply once the wind-down completes.
    Shutdown(oneshot::Sender<()>),
}

/// Resolve the live PTY for an id naming an agent provider or a companion terminal,
/// unifying the write and resize path for both.
fn pty_for<'a>(engine: &'a Engine, id: &str) -> Option<&'a PtyClient> {
    engine
        .providers
        .get(TabIdRef::new(id))
        .or_else(|| engine.companion_terminals.get(id).map(|t| &t.client))
}

const TICK: Duration = Duration::from_millis(50);

/// Consider the spine fingerprint check only every few ticks, since
/// [`SpineCheck::maybe_check`] gates it further on the change signals.
const SPINE_CHECK_TICK_INTERVAL: u32 = 5;

/// Every ~40 ticks (~2s), run an unconditional spine fingerprint comparison so
/// mutations that do not bump `mutation_version` are still published.
const SPINE_BACKSTOP_TICK_INTERVAL: u32 = 40;

/// Per-iteration control for [`run_engine_loop`]; `Exit` returns the engine to the
/// caller without shutting any PTY down.
pub(crate) enum LoopControl {
    Continue,
    Exit,
}

/// The loop-side ends of the actor channels, with [`EngineHandle`] holding the
/// caller-facing ends. Both serve paths run the same loop body.
pub(crate) struct ActorLoopEnds {
    req_rx: mpsc::Receiver<EngineRequest>,
    status_tx: broadcast::Sender<WireStatus>,
    status_clear_tx: broadcast::Sender<Option<String>>,
    status_snapshot_tx: watch::Sender<Vec<KeyedWireStatus>>,
    /// The same counter as [`EngineHandle::events_watchers`].
    events_watchers: Arc<AtomicUsize>,
    /// The connection registry of the router serving now, filled by each
    /// router as it is built, which starts after the loop.
    serving_connections: ServingConnections,
    /// Fires `()` once per successful config reload so the web layer can emit a
    /// `config.changed` event on its event bus.
    config_reload_tx: broadcast::Sender<()>,
    /// Fires a [`SpineChange`] whenever the projected projects or sessions portion
    /// of the spine changes; the document itself travels on `workspace_tx`.
    spine_change_tx: broadcast::Sender<SpineChange>,
    /// Publishes the whole workspace document each time the loop rebuilds its cached
    /// serialization; a `watch` so its current value replays to a new subscriber.
    workspace_tx: watch::Sender<Option<Arc<WorkspaceDoc>>>,
    /// Shared with the caller-facing [`EngineHandle`] and every PTY forwarder, so an
    /// inline `Shutdown` request makes forwarders exit promptly.
    shutdown_flag: Arc<AtomicBool>,
    /// The same limits as [`EngineHandle::live_limits`]: each successful reload
    /// stores its `[server]` values here so the routes read them next request.
    live_limits: Arc<LiveServerLimits>,
    /// The same registry as [`EngineHandle::pty_input_owners`]: the loop overlays
    /// the current input owners onto the projected spine every check.
    pty_input_owners: Arc<PtySizeOwners>,
    /// The serve's live Tailscale-mode handle, filled by the serve path once its
    /// loop exists; empty means nothing is serving.
    tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>>,
    tick: Duration,
}

/// Extract the reloaded `Config` from a reload follow-up reaction, consuming it;
/// `None` for any reaction that neither is nor wraps one.
fn take_apply_reloaded_config(reaction: EventReaction) -> Option<Box<dux_core::config::Config>> {
    match reaction {
        EventReaction::ApplyReloadedConfig(config) => Some(config),
        EventReaction::Multi(reactions) => {
            reactions.into_iter().find_map(take_apply_reloaded_config)
        }
        _ => None,
    }
}

/// What a config-adopted reaction carries: the config it replaced, whether the
/// GitHub integration was on before, and what failed.
fn find_config_adopted(
    reaction: &EventReaction,
) -> Option<(dux_core::config::Config, bool, String)> {
    match reaction {
        EventReaction::ConfigAdopted {
            before,
            github_was_enabled,
            error,
        } => Some(((**before).clone(), *github_was_enabled, error.clone())),
        EventReaction::Multi(reactions) => reactions.iter().find_map(find_config_adopted),
        _ => None,
    }
}

/// The reason a refused reload carries, whether the reaction is bare or inside
/// a `Multi`.
fn find_config_reload_refused(reaction: &EventReaction) -> Option<&str> {
    match reaction {
        EventReaction::OpenConfigReloadFailedModal(message) => Some(message),
        EventReaction::Multi(reactions) => reactions.iter().find_map(find_config_reload_refused),
        _ => None,
    }
}

/// Which way of serving a reload arrived at, because each owes a different set of
/// restart sentences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServeSurface {
    /// `dux server`: the only one whose console reads `[server] color`.
    DuxServer,
    /// The `start-web-server` flip: the only one with a log viewer, sized from
    /// `log_viewer_lines` when it starts.
    Flip,
    /// The background server beside the terminal UI.
    Background,
}

/// The warning a reload owes about `[server]` settings it could not make live, or
/// `None` when nothing startup-bound moved.
fn server_restart_warning_copy(
    prev: &dux_core::config::ServerConfig,
    next: &dux_core::config::ServerConfig,
    surface: ServeSurface,
) -> Option<StatusText> {
    let background = surface == ServeSurface::Background;
    let mut sentences: Vec<StatusText> = Vec::new();
    let bind_names = server_bind_setting_names(prev, next);
    if !bind_names.is_empty() {
        sentences.push(
            format!(
                "Server settings changed in config that are read only when a listener binds \
                 ({}); restart the server to apply them.",
                bind_names.join(", ")
            )
            .into(),
        );
        if background {
            sentences.push(
                "With the background server, stopping and starting it again is the restart.".into(),
            );
        }
    }
    if prev.color != next.color {
        sentences.push(dux_core::status_text![
            "The [server] color setting changed; the console that reads it is built by ",
            q("dux server"),
            ", so it applies the next time you start ",
            q("dux server"),
            "."
        ]);
    }
    if let Some(sentence) = dux_core::control_socket::moved_warning(prev, next) {
        sentences.push(sentence.into());
    }
    if surface == ServeSurface::Flip && server_log_viewer_settings_changed(prev, next) {
        sentences.push(
            "The [server] log_viewer_lines setting changed; the log viewer is sized when \
             start-web-server starts, so it applies the next time you run it."
                .into(),
        );
    }
    if server_log_file_settings_changed(prev, next) {
        let changed = server_log_file_setting_names(prev, next);
        sentences.push(
            format!(
                "The [server] {} setting changed; server.log is opened when a server starts, \
                 so it applies the next time one starts.",
                changed.join(", ")
            )
            .into(),
        );
    }
    // Not in background mode: that serve never draws QR codes.
    if prev.qr_codes != next.qr_codes && !background {
        sentences.push(dux_core::status_text![
            "The [server] qr_codes setting changed; it is read when ",
            q("dux server"),
            " or the start-web-server flip starts serving, so it applies the next time one of \
             them starts."
        ]);
    }
    let mut sentences = sentences.into_iter();
    let mut joined = sentences.next()?;
    for sentence in sentences {
        joined.push(" ");
        joined.push(sentence);
    }
    Some(joined)
}

/// Bound on the engine request channel: a burst buffer, since the engine drains it
/// every tick. Reply sends wait when full; fire-and-forget sends drop.
const REQ_CHANNEL_CAPACITY: usize = 1024;

/// What the engine knows of an agent's folder, for the folder-files lookup.
#[derive(Debug)]
pub enum StandaloneFolderAnswer {
    /// No agent has that id.
    UnknownSession,
    /// The agent runs in a worktree.
    InWorktree,
    /// The agent runs in a folder.
    Folder {
        /// The folder's path.
        path: String,
        /// Whether dux created the folder.
        created_by_dux: bool,
        /// Every other agent, for the lookup to find one sharing the folder.
        others: Vec<dux_core::agent_folders::OtherAgent>,
    },
}

/// The `[server]` limits a running listener can adopt from a config reload; every
/// other `[server]` setting is frozen at bind and reported by the restart warning.
#[derive(Debug)]
pub struct LiveServerLimits {
    search_index_max_files: AtomicUsize,
    plain_folder_line_count_max_bytes: std::sync::atomic::AtomicU64,
    access_log: AtomicBool,
    pty_send_timeout_seconds: AtomicUsize,
    heartbeat_deadline_seconds: AtomicUsize,
    /// `[server] presence_grace_seconds`, read as each terminal socket closes.
    presence_grace_seconds: std::sync::atomic::AtomicU64,
    /// `[server] allowed_hosts`, which the Host guard reads per request, so a
    /// reload that edits the list applies to the running listener.
    allowed_hosts: crate::host_guard::LiveHostNames,
    /// `[server.auth]`, which the auth layer reads per request; every reload path
    /// adopts it, so it applies with no restart.
    auth: Arc<crate::auth::LiveAuth>,
}

impl Default for LiveServerLimits {
    fn default() -> Self {
        Self {
            search_index_max_files: AtomicUsize::new(0),
            plain_folder_line_count_max_bytes: std::sync::atomic::AtomicU64::new(
                dux_core::config::DEFAULT_PLAIN_FOLDER_LINE_COUNT_MAX_BYTES,
            ),
            access_log: AtomicBool::new(false),
            pty_send_timeout_seconds: AtomicUsize::new(0),
            heartbeat_deadline_seconds: AtomicUsize::new(0),
            presence_grace_seconds: std::sync::atomic::AtomicU64::new(0),
            allowed_hosts: crate::host_guard::LiveHostNames::default(),
            auth: Arc::new(crate::auth::LiveAuth::default()),
        }
    }
}

impl LiveServerLimits {
    /// The live `[server.auth]` section. Shared, not copied.
    pub fn auth(&self) -> Arc<crate::auth::LiveAuth> {
        Arc::clone(&self.auth)
    }

    /// The Host guard's configured-hosts set. Shared, not copied: the guard
    /// holds this same set and sees every later [`Self::set_allowed_hosts`].
    pub fn allowed_hosts(&self) -> crate::host_guard::LiveHostNames {
        self.allowed_hosts.clone()
    }

    pub(crate) fn set_allowed_hosts(&self, hosts: &[String]) {
        self.allowed_hosts.replace(hosts);
    }

    /// Cap on the editor's file-search flat walk. `0` disables the cap.
    pub fn search_index_max_files(&self) -> usize {
        self.search_index_max_files.load(Ordering::Relaxed)
    }

    /// Replace the cap on the editor's file-search flat walk; `0` disables it.
    pub fn set_search_index_max_files(&self, value: usize) {
        self.search_index_max_files.store(value, Ordering::Relaxed);
    }

    /// Per-file byte limit for counting lines in a standalone plain folder.
    pub fn plain_folder_line_count_max_bytes(&self) -> u64 {
        self.plain_folder_line_count_max_bytes
            .load(Ordering::Relaxed)
    }

    /// Replace the per-file byte limit for counting lines in a standalone plain folder.
    pub fn set_plain_folder_line_count_max_bytes(&self, value: u64) {
        self.plain_folder_line_count_max_bytes
            .store(value, Ordering::Relaxed);
    }

    /// Whether the per-request access log is on.
    pub fn access_log(&self) -> bool {
        self.access_log.load(Ordering::Relaxed)
    }

    pub(crate) fn set_access_log(&self, value: crate::server::AccessLog) {
        self.access_log
            .store(value == crate::server::AccessLog::On, Ordering::Relaxed);
    }

    /// Deadline on one of a PTY socket's opening sends, in seconds, read when a
    /// socket opens so a reload applies to the next connection, not the attached ones.
    pub fn pty_send_timeout_seconds(&self) -> usize {
        self.pty_send_timeout_seconds.load(Ordering::Relaxed)
    }

    pub(crate) fn set_pty_send_timeout_seconds(&self, value: usize) {
        self.pty_send_timeout_seconds
            .store(value, Ordering::Relaxed);
    }

    /// How long a browser waits for the server's answer to one beat before treating
    /// the socket as half-open. Stored as the browser uses it; `0` means not seeded.
    pub fn heartbeat_deadline_seconds(&self) -> usize {
        self.heartbeat_deadline_seconds.load(Ordering::Relaxed)
    }

    pub(crate) fn set_heartbeat_deadline_seconds(&self, value: usize) {
        self.heartbeat_deadline_seconds
            .store(value, Ordering::Relaxed);
    }

    /// How long a browser tab keeps counting as attached to a terminal it was
    /// looking at after that terminal's socket closed.
    pub fn presence_grace(&self) -> Duration {
        Duration::from_secs(self.presence_grace_seconds.load(Ordering::Relaxed))
    }

    pub(crate) fn set_presence_grace_seconds(&self, value: u64) {
        self.presence_grace_seconds.store(value, Ordering::Relaxed);
    }

    /// Adopt every value from a reloaded `[server]` section. `source` is the text it
    /// was read from, when there is one.
    pub fn store_from(&self, server: &dux_core::config::ServerConfig, source: Option<&str>) {
        self.set_search_index_max_files(server.search_index_max_files);
        self.set_plain_folder_line_count_max_bytes(server.plain_folder_line_count_max_bytes);
        self.set_access_log(crate::server::AccessLog::of(server));
        // As dux uses them, through the functions `dux config get` reports. A
        // `u32` always fits a `usize` on the 64-bit targets dux supports.
        self.set_pty_send_timeout_seconds(
            usize::try_from(
                dux_core::config_effective::effective_pty_send_timeout_seconds(
                    server.pty_send_timeout_seconds,
                ),
            )
            .unwrap_or(usize::MAX),
        );
        self.set_heartbeat_deadline_seconds(
            usize::try_from(
                dux_core::config_effective::effective_heartbeat_deadline_seconds(
                    server.heartbeat_deadline_seconds,
                    server.heartbeat_seconds,
                ),
            )
            .unwrap_or(usize::MAX),
        );
        self.set_presence_grace_seconds(server.presence_grace_seconds);
        self.set_allowed_hosts(&server.allowed_hosts);
        self.auth.store(&server.auth, source);
    }
}

/// Build the actor channels and split them into the caller-facing [`EngineHandle`]
/// and the loop-side [`ActorLoopEnds`]; every server entry point calls this.
pub(crate) fn build_actor_channels(engine: &Engine) -> (EngineHandle, ActorLoopEnds) {
    let (req_tx, req_rx) = mpsc::channel::<EngineRequest>(REQ_CHANNEL_CAPACITY);
    // Status travels three channels: `status_tx` for live statuses, `status_clear_tx`
    // for cleared keys, and `status_snapshot_tx` holding every open status.
    let (status_tx, _status_rx) = broadcast::channel::<WireStatus>(256);
    let (status_clear_tx, _status_clear_rx) = broadcast::channel::<Option<String>>(256);
    let (status_snapshot_tx, status_snapshot_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
    // Config-reload notifier: the loop fires `()` on each successful reload, which
    // the web forwarder turns into a `config.changed` event.
    let (config_reload_tx, _config_reload_rx) = broadcast::channel::<()>(8);
    // Spine-change notifier: the loop fires a `SpineChange` per changed side, which
    // the web forwarder turns into a coarse `projects.changed` / `sessions.changed`.
    let (spine_change_tx, _spine_change_rx) = broadcast::channel::<SpineChange>(64);
    // Workspace-document publication: the loop replaces this each time it rebuilds the
    // cached serialization, and every `/ws/events` connection is handed the new document.
    let (workspace_tx, workspace_rx) = watch::channel::<Option<Arc<WorkspaceDoc>>>(None);
    let shutdown_flag = Arc::new(AtomicBool::new(false));
    // How many `/ws/events` connections are up, built here because the loop starts
    // before the router and both sides need the same Arc.
    let events_watchers = Arc::new(AtomicUsize::new(0));
    let serving_connections = ServingConnections::default();
    // The input-ownership registry bridges the loop and the web layer: the PTY socket
    // handlers write claims into it and the loop's spine check reads them back out.
    let pty_input_owners = Arc::new(PtySizeOwners::default());
    engine.attachments.use_owners(Arc::clone(&pty_input_owners));
    // Built here for the same reason as `pty_input_owners`: the loop starts
    // before the router exists, so both sides have to be handed the same Arc.
    let live_limits = Arc::new(LiveServerLimits::default());
    live_limits.set_presence_grace_seconds(engine.config.server.presence_grace_seconds);
    live_limits.set_plain_folder_line_count_max_bytes(
        engine.config.server.plain_folder_line_count_max_bytes,
    );
    // The password and the rest of `[server.auth]` hold from the first request,
    // before any router seeds the other limits.
    live_limits.auth().store(
        &engine.config.server.auth,
        engine.config.source_text.as_str(),
    );
    // Filled by the serve path once its loop exists, which is after the actor is
    // already running on `dux server`; empty means nothing is serving.
    let tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>> =
        Arc::new(std::sync::OnceLock::new());
    (
        EngineHandle {
            req_tx,
            instance_id: match engine.session_store.instance_id() {
                Ok(id) => Some(Arc::from(id)),
                Err(error) => {
                    dux_core::logger::warn(&format!(
                        "could not read this dux's instance id from its database: {error:#}"
                    ));
                    None
                }
            },
            status_tx: status_tx.clone(),
            status_clear_tx: status_clear_tx.clone(),
            status_snapshot_rx,
            events_watchers: Arc::clone(&events_watchers),
            serving_connections: serving_connections.clone(),
            config_reload_tx: config_reload_tx.clone(),
            spine_change_tx: spine_change_tx.clone(),
            workspace_rx,
            shutdown_flag: Arc::clone(&shutdown_flag),
            has_active_processes: Arc::clone(&engine.has_active_processes),
            pty_input_owners: Arc::clone(&pty_input_owners),
            live_limits: Arc::clone(&live_limits),
            tailscale_mode_control: Arc::clone(&tailscale_mode_control),
            paths: Arc::new(engine.paths.clone()),
            reload_surface: engine.surface.start_surface(),
            admission: process_admission(engine),
            worktree_ops: engine.worktree_ops().clone(),
            worker_tx: engine.worker_tx.clone(),
            settled_programs: engine.removal_coordination.settled_programs.clone(),
            operations: engine.operations.clone(),
            attachments: engine.attachments.clone(),
            #[cfg(test)]
            refresh_requests: Arc::new(std::sync::Mutex::new(Vec::new())),
        },
        ActorLoopEnds {
            req_rx,
            status_tx,
            status_clear_tx,
            status_snapshot_tx,
            events_watchers,
            serving_connections,
            config_reload_tx,
            spine_change_tx,
            workspace_tx,
            shutdown_flag,
            pty_input_owners,
            live_limits,
            tailscale_mode_control: Arc::clone(&tailscale_mode_control),
            tick: TICK,
        },
    )
}

/// What a test's stand-in channel does with one request on its way to the engine.
#[cfg(test)]
pub(crate) enum Pass {
    /// Hand it to the engine.
    Forward,
    /// Drop it, so the engine never answers it.
    Drop,
    /// Hand it to the engine and take no request after it.
    ForwardThenClose,
}

/// `handle` with each request shown to `pass` first, so a test can have the engine
/// never answer one, or stop taking requests after one.
#[cfg(test)]
pub(crate) fn passing_through(
    mut handle: EngineHandle,
    mut pass: impl FnMut(&EngineRequest) -> Pass + Send + 'static,
) -> EngineHandle {
    let engine = handle.req_tx.clone();
    let (tx, mut rx) = mpsc::channel(REQ_CHANNEL_CAPACITY);
    handle.req_tx = tx;
    tokio::spawn(async move {
        while let Some(request) = rx.recv().await {
            match pass(&request) {
                Pass::Forward => {
                    if engine.send(request).await.is_err() {
                        return;
                    }
                }
                Pass::Drop => drop(request),
                Pass::ForwardThenClose => {
                    rx.close();
                    let _ = engine.send(request).await;
                    return;
                }
            }
        }
    });
    handle
}

/// `handle` with every change the engine applies answered without its
/// operation record, as when the record cannot be found.
#[cfg(test)]
pub(crate) fn answering_without_records(handle: EngineHandle) -> EngineHandle {
    rewriting_outcomes(handle, |outcome| outcome.operation = None)
}

/// `handle` with every change the engine applies answered with its outcome
/// passed through `rewrite` first, as the engine could have answered it.
#[cfg(test)]
pub(crate) fn rewriting_outcomes(
    mut handle: EngineHandle,
    rewrite: fn(&mut WireCommandOutcome),
) -> EngineHandle {
    let engine = handle.req_tx.clone();
    let (tx, mut rx) = mpsc::channel(REQ_CHANNEL_CAPACITY);
    handle.req_tx = tx;
    tokio::spawn(async move {
        while let Some(request) = rx.recv().await {
            let request = match request {
                EngineRequest::ApplyWire(command, reply, origin, followed, asker) => {
                    let (inner, answer) =
                        oneshot::channel::<Result<WireCommandOutcome, WireError>>();
                    tokio::spawn(async move {
                        if let Ok(result) = answer.await {
                            let _ = reply.send(result.map(|mut outcome| {
                                rewrite(&mut outcome);
                                outcome
                            }));
                        }
                    });
                    EngineRequest::ApplyWire(command, inner, origin, followed, asker)
                }
                other => other,
            };
            if engine.send(request).await.is_err() {
                return;
            }
        }
    });
    handle
}

/// The address admission `engine` keeps for its whole life, made the first
/// time a serve asks for it.
fn process_admission(engine: &Engine) -> Arc<crate::auth::admission::Admission> {
    let held = engine.serve_memory.get_or_init(|| {
        let admission: Arc<dyn std::any::Any + Send + Sync> =
            Arc::new(crate::auth::admission::Admission::default());
        admission
    });
    Arc::clone(held)
        .downcast::<crate::auth::admission::Admission>()
        .unwrap_or_default()
}

/// Spawn the four global background workers on `engine`. Both the TUI and every
/// server entry point call this, and the long-lived pollers are idempotent.
pub(crate) fn spawn_global_workers(engine: &mut Engine) {
    engine.spawn_changed_files_poller();
    engine.spawn_branch_sync_worker();
    engine.spawn_project_branch_status_checks();
    engine.spawn_gh_status_check();
}

/// How long to wait for an agent provider to come up before failing a subscribe,
/// after which a stale `Busy` entry is upgraded to `Warning`.
const LAUNCH_TIMEOUT: Duration = dux_core::statusline::BUSY_TIMEOUT;

/// A subscribe that is waiting for its provider to be launched or resumed; the
/// reply is held until the session appears or the deadline passes.
struct PendingSubscribe {
    /// The tab whose provider this subscribe waits on, never a session id.
    tab_id: TabId,
    reply: Option<oneshot::Sender<Result<PtySubscription, String>>>,
    deadline: Instant,
}

/// Why a project setting a browser asked for was not wholly saved, in the
/// sentence the browser shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectSaveFailure {
    /// Nothing changed: the change was refused before it reached the worker,
    /// with everything the refusal carried.
    NotSaved(WireError),
    /// Nothing changed: the session database could not be written.
    NotWritten(String),
    /// Nothing changed: an earlier change to the project is still being
    /// saved or written, and the same change can succeed once it ends.
    InTheWay(WireError),
    /// The session database holds the change and memory follows it, but
    /// `config.toml` could not be updated, so the change can revert on restart.
    HalfSaved(String),
    /// The session database holds the change and `config.toml` is still being
    /// written; its outcome follows as a status, and ends the operation record
    /// named, when there is one.
    StillWriting {
        sentence: String,
        /// The parts `sentence` was built from, when it names things.
        segments: Option<Vec<dux_core::prose::ProseSegment>>,
        operation: Option<String>,
    },
    /// The engine stopped answering after the request was sent, so nobody can say
    /// whether the change was saved.
    NoAnswer,
    /// The request never reached the engine, so nothing was saved.
    NotSent,
}

impl ProjectSaveFailure {
    /// The engine refused the change before it reached the worker.
    fn refused(error: &anyhow::Error) -> Self {
        let error = WireError::of(error);
        if error.reason == dux_core::answer::Reason::InTheWay {
            Self::InTheWay(error)
        } else {
            Self::NotSaved(error)
        }
    }
}

/// Why a change sent to the engine did not succeed.
#[derive(Debug)]
pub(crate) enum WireFailure {
    /// The engine refused it, with why.
    Refused(WireError),
    /// The engine took it and stopped answering, so nobody knows if it was made.
    NoAnswer,
    /// It never reached the engine, so it was not made.
    NotSent,
}

impl WireFailure {
    /// The reason the change is answered with.
    pub(crate) fn reason(&self) -> dux_core::answer::Reason {
        match self {
            Self::Refused(error) => error.reason,
            Self::NoAnswer => dux_core::answer::Reason::NoAnswer,
            Self::NotSent => dux_core::answer::Reason::NotSent,
        }
    }

    /// The sentence the change is answered with: the engine's own, or what
    /// came of a request it never took or never answered.
    pub(crate) fn sentence(&self) -> String {
        match self {
            Self::Refused(error) => error.message.clone(),
            Self::NoAnswer => crate::answer::NO_ANSWER_SENTENCE.to_string(),
            Self::NotSent => crate::answer::not_sent_sentence(),
        }
    }
}

impl From<WireError> for WireFailure {
    fn from(error: WireError) -> Self {
        Self::Refused(error)
    }
}

impl From<String> for WireFailure {
    fn from(message: String) -> Self {
        Self::Refused(WireError::from(message))
    }
}

/// For the log only; a route answers with [`crate::answer::Answer`].
impl std::fmt::Display for WireFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(error) => f.write_str(&error.message),
            Self::NoAnswer => f.write_str("the engine took the request and never answered"),
            Self::NotSent => f.write_str("the request could not be handed to the engine"),
        }
    }
}

impl From<WireFailure> for crate::answer::Answer {
    fn from(failure: WireFailure) -> Self {
        let error = match failure {
            WireFailure::Refused(error) => error,
            WireFailure::NoAnswer => return crate::answer::no_answer(),
            WireFailure::NotSent => return crate::answer::not_sent(),
        };
        let mut answer = Self::new(error.reason, error.message);
        if let Some(segments) = error.segments {
            answer = answer.segments(segments.into_vec());
        }
        if let Some(subject) = error.subject {
            answer = answer.subject(subject);
        }
        if let Some(field) = error.field {
            answer = answer.field(field);
        }
        if let Some(operation) = error.operation {
            answer = answer.operation(operation);
        }
        if let Some(blockers) = error.attached {
            answer = answer.data(
                "blockers",
                crate::rest_common::blockers_with_keys(&blockers),
            );
        }
        answer
    }
}

/// Why a question put to the engine (does this exist, where is it, what is
/// the state now) got no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    /// The question never reached the engine.
    NotSent,
    /// The engine took the question and never answered it.
    NoAnswer,
}

impl From<Unanswered> for crate::answer::Answer {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::NotSent => crate::answer::not_sent(),
            Unanswered::NoAnswer => crate::answer::no_answer_to_question(),
        }
    }
}

impl axum::response::IntoResponse for Unanswered {
    fn into_response(self) -> axum::response::Response {
        crate::answer::Answer::from(self).into_response()
    }
}

/// For the log only; a route answers with [`crate::answer::Answer`].
impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent => f.write_str("the question could not be handed to the engine"),
            Self::NoAnswer => f.write_str("the engine took the question and never answered"),
        }
    }
}

/// A project setting saved on the project-persistence worker, whose route waits
/// for the worker's completion, matched by the id the dispatch handed out.
struct PendingProjectSave {
    reply: oneshot::Sender<Result<(), ProjectSaveFailure>>,
}

/// The setting a project change saves and the project it belongs to, for the
/// sentences a browser is answered with; `None` for an add or a removal.
fn project_setting_named(
    action: &dux_core::worker::ProjectPersistenceAction,
) -> Option<(&'static str, &str)> {
    use dux_core::worker::ProjectPersistenceAction as Action;
    match action {
        Action::UpdateDefaultProvider { project_name, .. } => {
            Some(("default provider", project_name))
        }
        Action::UpdateAutoReopen { project_name, .. } => {
            Some(("auto-reopen setting", project_name))
        }
        Action::UpdateStartupCommand { project_name, .. } => {
            Some(("startup command", project_name))
        }
        Action::ChangeEnv { project_name, .. } => Some(("environment", project_name)),
        Action::Add { .. } | Action::Remove { .. } | Action::Delete { .. } => None,
    }
}

/// The caller-facing end of the engine actor: every route reaches the `!Send` engine
/// through this cloneable handle, over a channel or a shared registry.
#[derive(Clone)]
pub struct EngineHandle {
    req_tx: mpsc::Sender<EngineRequest>,
    /// This dux's instance id, read when the handle is made. `None` when it could
    /// not be read. A consistency check only, never an auth or ownership input.
    instance_id: Option<Arc<str>>,
    /// The engine's operation registry, shared by handle, so a client polls a record
    /// by id off the engine thread.
    operations: dux_core::operations::Operations,
    /// The engine's attachment registry, shared by handle, so the terminal sockets
    /// attach and detach off the engine thread.
    attachments: dux_core::attachments::Attachments,
    /// The engine's per-worktree registry of operations in flight, shared so the
    /// editor, upload and git routes can register the worktree they write into.
    worktree_ops: dux_core::worktree_ops::WorktreeOps,
    /// The engine's worker channel, where a look a route begins on a thread of its own
    /// tells the engine what it found.
    worker_tx: std::sync::mpsc::Sender<dux_core::worker::WorkerEvent>,
    /// The engine's recent settles of the questions about programs in a worktree,
    /// shared by handle so a route answers off the engine thread.
    settled_programs: dux_core::folder_programs::SettledLedger,
    status_tx: broadcast::Sender<WireStatus>,
    status_clear_tx: broadcast::Sender<Option<String>>,
    status_snapshot_rx: watch::Receiver<Vec<KeyedWireStatus>>,
    /// How many `/ws/events` connections are up, bumped and dropped beside the
    /// connection registry, so the count and the registry cannot come apart.
    events_watchers: Arc<AtomicUsize>,
    /// The same slot as [`ActorLoopEnds::serving_connections`].
    serving_connections: ServingConnections,
    /// Notifies on each successful config reload; the web layer re-emits a
    /// `config.changed` event so clients refetch `/api/v1/bootstrap`.
    config_reload_tx: broadcast::Sender<()>,
    /// Notifies on each projects/sessions spine change; the web layer re-emits a
    /// coarse `projects.changed` / `sessions.changed` event.
    spine_change_tx: broadcast::Sender<SpineChange>,
    /// The receiving end of the workspace-document publication, held for the life
    /// of the handle so a publish with no other receiver still reaches the replay.
    workspace_rx: watch::Receiver<Option<Arc<WorkspaceDoc>>>,
    /// Tripped when the server is tearing down, so PTY forwarders' blocking
    /// `recv_timeout` loops exit promptly even while the engine stays alive.
    shutdown_flag: Arc<AtomicBool>,
    /// A clone of the engine's `has_active_processes` flag, read here as a local
    /// atomic load so the changed-files poller can pick its cadence.
    has_active_processes: Arc<AtomicBool>,
    /// The per-PTY input-ownership registry, shared by the socket handlers, the
    /// file-drop route, and the loop's spine overlay.
    pty_input_owners: Arc<PtySizeOwners>,
    /// The `[server]` limits a reload can move on a bound listener, shared with
    /// the router the same way and for the same reason as `pty_input_owners`.
    live_limits: Arc<LiveServerLimits>,
    /// Where this engine's config and session database live, for the auth layer's own
    /// writes (a password, a ban, the warning's dismissal).
    paths: Arc<dux_core::config::DuxPaths>,
    /// Which surface's start checks this engine's reload refuses a file by:
    /// `dux server`'s, or the terminal UI's for the flip and the background server.
    reload_surface: dux_core::config::Surface,
    /// The web layer's address admission for this engine's whole life, so every serve
    /// over it shares bans held in memory, failure counts and waits.
    admission: Arc<crate::auth::admission::Admission>,
    /// The same slot as [`ActorLoopEnds::tailscale_mode_control`], handed to the
    /// actor by the serve path once the actor is already running.
    tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>>,
    /// Test-only tally of the worktrees [`Self::refresh_changed_files`] was asked
    /// to recompute, newest last.
    #[cfg(test)]
    refresh_requests: Arc<std::sync::Mutex<Vec<String>>>,
}

// Axum state must be `Send + Sync`; a regression here fails at compile time,
// not at the router boundary.
const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<EngineHandle>();
};

impl std::fmt::Debug for EngineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineHandle")
            .field("instance_id", &self.instance_id)
            .finish_non_exhaustive()
    }
}

impl EngineHandle {
    /// Hand the actor this serve's live Tailscale-mode handle; a second call is
    /// ignored.
    pub(crate) fn set_tailscale_mode_control(
        &self,
        control: crate::serve_legs::TailscaleModeControl,
    ) {
        let _ = self.tailscale_mode_control.set(control);
    }

    /// The teardown flag PTY forwarders poll, so a blocking loop breaks within one
    /// timeout window once the server starts winding down.
    pub(crate) fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown_flag)
    }

    /// Subscribe to every status the engine broadcasts to browsers, from now on.
    pub fn subscribe_status(&self) -> broadcast::Receiver<WireStatus> {
        self.status_tx.subscribe()
    }

    /// Subscribe to the clear broadcast: `None` is the anonymous slot, `Some(key)`
    /// a named keyed op, which the `/ws/events` socket turns into `status_cleared`.
    pub fn subscribe_status_clears(&self) -> broadcast::Receiver<Option<String>> {
        self.status_clear_tx.subscribe()
    }

    /// All currently open statuses (anonymous and keyed), so a client connecting
    /// mid-operation sees every active toast at once.
    pub fn status_snapshot(&self) -> Vec<KeyedWireStatus> {
        self.status_snapshot_rx.borrow().clone()
    }

    /// A receiver for the pushed workspace document, whose current value is also
    /// the replay a newly-subscribed connection is handed.
    pub(crate) fn workspace_docs(&self) -> watch::Receiver<Option<Arc<WorkspaceDoc>>> {
        self.workspace_rx.clone()
    }

    /// Publish a non-engine producer's status through the shared status controller,
    /// so it auto-clears like every other status. No-op once the loop has exited.
    pub fn emit_status(&self, status: WireStatus) {
        // `try_send`: sync fire-and-forget. A full channel drops the status, so log it
        // with the tone and key; a closed channel is a normal shutdown.
        let tone = status.tone.clone();
        let key = status.key.clone();
        if let Err(mpsc::error::TrySendError::Full(_)) =
            self.req_tx.try_send(EngineRequest::EmitStatus(status))
        {
            dux_core::logger::warn(&format!(
                "engine request channel full: dropped a non-engine status update \
                 (tone={tone}, key={key:?})"
            ));
        }
    }

    /// Publish a status a non-engine producer owes to both surfaces, by putting it
    /// on the engine's worker lane rather than the web's broadcast.
    pub fn post_status(&self, status: dux_core::engine::StatusUpdate) {
        let key = status.key.clone();
        if let Err(mpsc::error::TrySendError::Full(_)) =
            self.req_tx.try_send(EngineRequest::PostStatus(status))
        {
            dux_core::logger::warn(&format!(
                "engine request channel full: dropped a worker-lane status update (key={key:?})"
            ));
        }
    }

    /// Dismiss a keyed status without replacing it, the valid final for an operation
    /// whose success is already on screen; an error path still posts a real final.
    pub fn clear_status(&self, key: &str) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self
            .req_tx
            .try_send(EngineRequest::ClearStatus(key.to_string()))
        {
            dux_core::logger::warn(&format!(
                "engine request channel full: dropped a status clear (key={key})"
            ));
        }
    }

    /// The counter the events socket keeps up to date; see the field.
    pub(crate) fn events_watchers(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.events_watchers)
    }

    /// Hand the actor the connection registry of the router being built, the
    /// one its status emitter asks whether a connection is still up.
    pub(crate) fn serve_connections(&self, registry: &Arc<crate::rest_common::ConnectionRegistry>) {
        self.serving_connections.serve(registry);
    }

    /// The warning and the error raised while no browser was connected, taken out of
    /// the controller in the same call.
    pub(crate) async fn take_late_status_finals(&self) -> Vec<KeyedWireStatus> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TakeLateStatusFinals(tx))
            .await
            .is_err()
        {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    /// How much bad news is waiting for the next page to open, without taking
    /// it. See [`EngineRequest::LateStatusFinalsWaiting`].
    pub async fn late_status_finals_waiting(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::LateStatusFinalsWaiting(tx))
            .await
            .is_err()
        {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    pub(crate) async fn apply_wire(
        &self,
        command: WireCommand,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.apply_wire_scoped(command, StatusScope::All).await
    }

    /// Reload `config.toml` after dux wrote it itself, without announcing it.
    pub(crate) async fn reload_after_own_config_write(
        &self,
    ) -> Result<WireCommandOutcome, WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ReloadAfterOwnConfigWrite(tx))
            .await
            .map_err(|_| WireFailure::NotSent)?;
        rx.await
            .map_err(|_| WireFailure::NoAnswer)?
            .map_err(WireFailure::Refused)
    }

    /// Save one project setting and answer once it is written to the session
    /// database and mirrored into `config.toml`.
    pub(crate) async fn save_project_setting(
        &self,
        command: WireCommand,
        origin: StatusScope,
    ) -> Result<(), ProjectSaveFailure> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::SaveProjectSetting(command, origin, tx))
            .await
            .map_err(|_| ProjectSaveFailure::NotSent)?;
        rx.await.map_err(|_| ProjectSaveFailure::NoAnswer)?
    }

    /// Like [`apply_wire_scoped`](Self::apply_wire_scoped), followed as an
    /// operation of `kind`: the outcome carries the record a client polls in
    /// `operation`, `None` when it cannot be found.
    pub(crate) async fn apply_wire_asked(
        &self,
        command: WireCommand,
        origin: StatusScope,
        kind: OperationKind,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.send_apply_wire(
            command,
            origin,
            Some(Followed {
                kind: Some(kind),
                answered: true,
                force_connected: false,
                accepted_connected: None,
                requester: None,
                keep_until: None,
            }),
        )
        .await
    }

    /// [`apply_wire_asked`](Self::apply_wire_asked) when `operation` asks to
    /// follow the change, else [`apply_wire_recorded`](Self::apply_wire_recorded),
    /// with the record kept at least until `keep_until` from the moment it opens.
    pub(crate) async fn apply_wire_kept(
        &self,
        command: WireCommand,
        origin: StatusScope,
        kind: OperationKind,
        operation: &crate::rest_common::OperationQuery,
        keep_until: Option<std::time::Instant>,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.send_apply_wire(
            command,
            origin,
            Some(Followed {
                kind: Some(kind),
                answered: operation.asked(),
                force_connected: false,
                accepted_connected: None,
                requester: None,
                keep_until,
            }),
        )
        .await
    }

    /// Like [`apply_wire_scoped`](Self::apply_wire_scoped), with the same answer,
    /// for a change a route records as an operation the client did not follow.
    pub(crate) async fn apply_wire_recorded(
        &self,
        command: WireCommand,
        origin: StatusScope,
        kind: OperationKind,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.send_apply_wire(
            command,
            origin,
            Some(Followed {
                kind: Some(kind),
                answered: false,
                force_connected: false,
                accepted_connected: None,
                requester: None,
                keep_until: None,
            }),
        )
        .await
    }

    /// A change that would end terminals somebody may be attached to, recorded as an
    /// operation of `kind`. Refused with who is attached unless `force_connected`.
    pub(crate) async fn apply_wire_guarded(
        &self,
        command: WireCommand,
        origin: StatusScope,
        followed: Followed,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.send_apply_wire(command, origin, Some(followed)).await
    }

    /// Hand `command` to the engine and wait for its answer, telling a request
    /// that never reached the engine from one it stopped answering about.
    async fn send_apply_wire(
        &self,
        command: WireCommand,
        origin: StatusScope,
        followed: Option<Followed>,
    ) -> Result<WireCommandOutcome, WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ApplyWire(
                command,
                tx,
                origin,
                followed,
                RowAsker::current(),
            ))
            .await
            .map_err(|_| WireFailure::NotSent)?;
        rx.await
            .map_err(|_| WireFailure::NoAnswer)?
            .map_err(WireFailure::Refused)
    }

    /// Whether this request's asker may make `change`; `423` while another device
    /// drives the row, `503` when the engine is gone.
    pub(crate) async fn admit_row_change(
        &self,
        change: RowChange,
    ) -> Result<(), crate::rest_common::RouteRejection> {
        self.admit_write(change).await.map(|_| ())
    }

    /// Whether this request's asker may write to the disk through `through`, answering
    /// the folders no destination may be inside; `423` when another device drives the row.
    pub(crate) async fn admit_write(
        &self,
        through: RowChange,
    ) -> Result<dux_core::engine::DrivenFolders, crate::rest_common::RouteRejection> {
        let rejection = |answer: crate::answer::Answer| {
            crate::rest_common::RouteRejection::from(axum::response::IntoResponse::into_response(
                answer,
            ))
        };
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::AdmitRowChange(
                through,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| rejection(crate::answer::not_sent()))?;
        rx.await
            .map_err(|_| rejection(crate::answer::no_answer_to_question()))?
            .map_err(|driven| crate::row_asker::driven_prose_refusal(&driven.prose()))
    }

    /// Who is attached to which agent tab and terminal.
    pub fn attachments(&self) -> &dux_core::attachments::Attachments {
        &self.attachments
    }

    /// The engine's operation registry.
    pub fn operations(&self) -> &dux_core::operations::Operations {
        &self.operations
    }

    /// Like [`apply_wire`](Self::apply_wire) but tags the command with the originating
    /// connection's [`StatusScope`], so its statuses reach only that connection.
    pub(crate) async fn apply_wire_scoped(
        &self,
        command: WireCommand,
        origin: StatusScope,
    ) -> Result<WireCommandOutcome, WireFailure> {
        self.send_apply_wire(command, origin, None).await
    }

    /// Bump and return the next monotonic changed-files revision for `session_id`.
    /// Returns `0` only if the engine thread is gone.
    pub async fn next_changes_rev(&self, session_id: String) -> u64 {
        let (tx, rx) = oneshot::channel();
        let sid = session_id.clone();
        if self
            .req_tx
            .send(EngineRequest::NextChangesRev(session_id, tx))
            .await
            .is_err()
        {
            // The engine thread is gone; the 0 fallback is treated as redundant, but
            // log it so a spurious non-advancing rev is explainable.
            dux_core::logger::warn(&format!(
                "next_changes_rev for session {sid}: engine thread gone; using rev 0 fallback"
            ));
            return 0;
        }
        if let Ok(rev) = rx.await {
            rev
        } else {
            dux_core::logger::warn(&format!(
                "next_changes_rev for session {sid}: engine reply dropped; using rev 0 fallback"
            ));
            0
        }
    }

    /// Whether any agent PTY is currently live, read as a local atomic load, which
    /// the changed-files poller uses to pick its cadence.
    pub fn has_active_processes(&self) -> bool {
        self.has_active_processes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Subscribe to a tab's PTY for a terminal socket of `page`, starting the tab
    /// when it is not running. `Err` is the sentence to log when nothing can attach.
    pub(crate) async fn subscribe_pty(
        &self,
        session_id: String,
        viewed: PaneVisibility,
        page: Option<dux_core::pty_owners::PageId>,
    ) -> Result<PtySubscription, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::SubscribePty(
                session_id,
                viewed,
                RowAsker::of_socket(page),
                tx,
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    pub(crate) fn write_pty(&self, session_id: String, bytes: Vec<u8>) {
        // `try_send`: keystrokes are fire-and-forget, and shedding under overload is
        // intended (the bounded channel caps memory).
        let _ = self
            .req_tx
            .try_send(EngineRequest::WritePty(session_id, bytes));
    }

    /// Enqueue a resize the owners lock has already stamped with `seq`; the apply site
    /// drops it if a later claim's geometry reached the child first.
    pub fn resize_pty(&self, session_id: String, rows: u16, cols: u16, seq: u64) {
        // `try_send`: a resize dropped under overload is self-correcting (the next
        // resize re-establishes the size).
        let _ = self
            .req_tx
            .try_send(EngineRequest::ResizePty(session_id, rows, cols, seq));
    }

    /// The PTY's current grid as `(rows, cols)`, or `None` when the id names no
    /// running PTY. Asked once per PTY-socket attach for the `connected` handshake.
    pub async fn pty_grid_size(&self, pty_id: String) -> Option<(u16, u16)> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::PtyGridSize(pty_id, tx))
            .await
            .ok()?;
        rx.await.ok().flatten()
    }

    /// A pane mounted off screen has come on screen. `try_send`: like a viewed
    /// ping it is a hint, and the next coming on screen sends another.
    pub(crate) fn pty_shown(&self, pty_id: String) {
        let _ = self.req_tx.try_send(EngineRequest::PtyShown(pty_id));
    }

    pub(crate) fn note_viewed(&self, pty_id: String) {
        // `try_send`: a viewed ping is periodic and best-effort; the next one
        // re-stamps the engagement window.
        let _ = self.req_tx.try_send(EngineRequest::NoteViewed(pty_id));
    }

    pub(crate) async fn subscribe_terminal(
        &self,
        terminal_id: String,
    ) -> Result<PtySubscription, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::SubscribeTerminal(terminal_id, tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    pub(crate) async fn create_terminal(
        &self,
        session_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::CreateTerminal(session_id, ticket, RowAsker::current(), tx),
            rx,
        )
        .await
    }

    /// Send `request`, whose reply comes back on `rx`, and wait for it: what the
    /// engine answered, its refusal, or why it never took or answered it.
    async fn ask<T, E>(
        &self,
        request: EngineRequest,
        rx: oneshot::Receiver<Result<T, E>>,
    ) -> Result<T, WireFailure>
    where
        WireFailure: From<E>,
    {
        self.req_tx
            .send(request)
            .await
            .map_err(|_| WireFailure::NotSent)?;
        rx.await
            .map_err(|_| WireFailure::NoAnswer)?
            .map_err(WireFailure::from)
    }

    /// Put `question`, whose answer comes back on `rx`, to the engine and wait
    /// for the answer, or why there is none.
    async fn question<T>(
        &self,
        question: EngineRequest,
        rx: oneshot::Receiver<T>,
    ) -> Result<T, Unanswered> {
        self.req_tx
            .send(question)
            .await
            .map_err(|_| Unanswered::NotSent)?;
        rx.await.map_err(|_| Unanswered::NoAnswer)
    }

    /// Create a project terminal (a plain shell at the project's repo root),
    /// replying `(terminal_id, label)`.
    pub(crate) async fn create_project_terminal(
        &self,
        project_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::CreateProjectTerminal(project_id, ticket, tx),
            rx,
        )
        .await
    }

    /// Create a standalone terminal (a plain shell in the user's home directory),
    /// replying `(terminal_id, label)`. Takes no owner id.
    pub(crate) async fn create_standalone_terminal(
        &self,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(EngineRequest::CreateStandaloneTerminal(ticket, tx), rx)
            .await
    }

    /// Add a terminal as the last tab of terminal row `row_id`, replying
    /// `(terminal_id, label)`; judged for the row's driver like an agent's terminal.
    pub(crate) async fn create_terminal_row_tab(
        &self,
        row_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::CreateTerminalRowTab(row_id, ticket, RowAsker::current(), tx),
            rx,
        )
        .await
    }

    /// The id of the row project or standalone terminal `terminal_id` is a tab of,
    /// `None` for an agent's terminal or an unknown id.
    pub(crate) async fn terminal_row_of(
        &self,
        terminal_id: String,
    ) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::TerminalRowOf(terminal_id, tx), rx)
            .await
    }

    /// Whether terminal row `row_id` is open.
    pub(crate) async fn terminal_row_open(&self, row_id: String) -> Result<bool, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::TerminalRowOpen(row_id, tx), rx)
            .await
    }

    /// Create an extra tab for `session_id` (provider `None` → project default),
    /// replying `(tab_id, provider)`. Direct-return, mirroring `create_terminal`.
    pub(crate) async fn create_agent_tab(
        &self,
        session_id: String,
        provider: Option<String>,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::CreateAgentTab(session_id, provider, ticket, RowAsker::current(), tx),
            rx,
        )
        .await
    }

    /// Start dormant tab `tab_id` explicitly (the "Start session" press); see
    /// [`EngineRequest::StartAgentTab`].
    pub(crate) async fn start_agent_tab(
        &self,
        tab_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(), WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::StartAgentTab(tab_id, ticket, RowAsker::current(), tx),
            rx,
        )
        .await
    }

    /// Hand a hook's report to the engine without waiting for it to be judged. A full channel
    /// drops the report and says so in `dux.log`; a closed one is a shutdown.
    pub(crate) fn hand_conversation_report(
        &self,
        report: dux_core::conversation::report::SocketReport,
    ) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self
            .req_tx
            .try_send(EngineRequest::ConversationReport(Box::new(report)))
        {
            dux_core::logger::warn(
                "engine request channel full: dropped a conversation report from a CLI's hook",
            );
        }
    }

    /// The session id that owns extra tab `tab_id`, or `None` when the tab is unknown
    /// or is a session-slot tab.
    pub(crate) async fn tab_session(&self, tab_id: String) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::TabSession(tab_id, tx), rx)
            .await
    }

    /// What terminal or tab `id` was, while a person's close of it waits for its
    /// program to exit; `None` for anything else.
    pub(crate) async fn closing_state(
        &self,
        id: String,
    ) -> Result<Option<dux_core::engine::ClosingShell>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ClosingState(id, tx), rx).await
    }

    /// The id of `session_id`'s session-slot tab (its first tab), or `None` when the
    /// session is unknown.
    pub(crate) async fn slot_tab_id(
        &self,
        session_id: String,
    ) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SlotTabId(session_id, tx), rx)
            .await
    }

    /// Whether `tab_id` names `session_id`'s session-slot tab. An unknown session
    /// answers `false`: it has no slot tab to name.
    pub(crate) async fn is_slot_tab(
        &self,
        session_id: String,
        tab_id: &str,
    ) -> Result<bool, Unanswered> {
        Ok(self.slot_tab_id(session_id).await?.as_deref() == Some(tab_id))
    }

    /// The create-agent branch preflight for `(project_id, name)`, which the create
    /// route uses to refuse an unconfirmed existing-branch attach with a 409.
    pub(crate) async fn create_agent_branch_plan(
        &self,
        project_id: String,
        name: String,
    ) -> Result<Option<dux_core::git::CreateAgentBranchPlan>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(
            EngineRequest::CreateAgentBranchPlan(project_id, name, tx),
            rx,
        )
        .await
    }

    /// Whether companion terminal `terminal_id` exists and is owned at `route`, so a
    /// nested route can refuse a terminal that belongs elsewhere.
    pub(crate) async fn terminal_at_route(
        &self,
        terminal_id: &str,
        route: TerminalRoute<'_>,
    ) -> Result<bool, Unanswered> {
        Ok(self
            .terminal_owner_of(terminal_id.to_string())
            .await?
            .is_some_and(|owner| owner.is_at_route(route)))
    }

    /// The owner (session or project) of companion terminal `terminal_id`, or `None`
    /// when the terminal is unknown, so a nested route can check its path owner.
    pub(crate) async fn terminal_owner_of(
        &self,
        terminal_id: String,
    ) -> Result<Option<TerminalOwner>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::TerminalOwnerOf(terminal_id, tx), rx)
            .await
    }

    /// A terminal's owner and the absolute directory it was spawned in, so a caller
    /// can check the owner against its route before serving from that root.
    pub(crate) async fn terminal_root(
        &self,
        terminal_id: String,
    ) -> Result<Option<(TerminalOwner, std::path::PathBuf)>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::TerminalRoot(terminal_id, tx), rx)
            .await
    }

    /// Whether the engine request channel is already closed, so no question can
    /// reach it.
    pub(crate) fn is_stopped(&self) -> bool {
        self.req_tx.is_closed()
    }

    /// SIGTERM the agent and terminal children so CLIs can save state, then stop the
    /// engine thread. A thread that is already gone means shutdown already happened.
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.req_tx.send(EngineRequest::Shutdown(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// The runtime PTY key a pane's addressed id names. A route resolves the pane id
    /// here before asking anything else about it, so every later lookup agrees.
    pub(crate) async fn pty_key_for_pane_id(
        &self,
        pane_id: String,
    ) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::PtyKeyForPaneId(pane_id, tx), rx)
            .await
    }

    /// Resolve `pty_id` to a file-drop destination. `None` when the pty id is
    /// unknown, the refusal when the agent's directory is out of reach.
    pub(crate) async fn file_drop_destination(
        &self,
        pty_id: String,
    ) -> Result<DropDestination, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::FileDropDestination(pty_id, tx), rx)
            .await
    }

    /// Resolve `pty_id` plus a root-relative directory to an editor file-tree drop
    /// destination: an agent's worktree, or a terminal's spawn directory; the
    /// refusal when the agent's directory is out of reach.
    pub(crate) async fn file_drop_tree_destination(
        &self,
        pty_id: String,
        dir: String,
    ) -> Result<DropDestination, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::FileDropTreeDestination(pty_id, dir, tx), rx)
            .await
    }

    /// The agent pane whose changed files a drop on `pty_id` could affect, as
    /// `(session id, worktree)`. `None` when no agent is behind the pane.
    pub(crate) async fn file_drop_refresh_target(
        &self,
        pty_id: String,
    ) -> Result<Option<(String, std::path::PathBuf)>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::FileDropRefreshTarget(pty_id, tx), rx)
            .await
    }

    /// See [`EngineRequest::NoteChangedFilesOutcome`]. Fire and forget: the
    /// status it may produce travels the engine's worker lane, not this call.
    pub async fn note_changed_files_outcome(
        &self,
        session_id: String,
        outcome: dux_core::changes_status::ReadOutcome,
    ) {
        let _ = self
            .req_tx
            .send(EngineRequest::NoteChangedFilesOutcome(session_id, outcome))
            .await;
    }

    /// See [`EngineRequest::RecordOfferedBranches`]. Fire and forget.
    pub async fn record_offered_branches(
        &self,
        session_id: String,
        names: Vec<dux_core::branch_history::SeenBranch>,
    ) {
        if names.is_empty() {
            return;
        }
        let _ = self
            .req_tx
            .send(EngineRequest::RecordOfferedBranches(session_id, names))
            .await;
    }

    pub(crate) async fn session_git_access(
        &self,
        session_id: String,
    ) -> Result<Option<dux_core::engine::SessionGitAccess>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SessionGitAccess(session_id, tx), rx)
            .await
    }

    pub(crate) async fn managed_working_copies(
        &self,
        session_ids: Vec<String>,
    ) -> Result<Vec<(String, std::path::PathBuf, dux_core::git::FolderRepoStatus)>, Unanswered>
    {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ManagedWorkingCopies(session_ids, tx), rx)
            .await
    }

    pub(crate) async fn record_managed_worktree_status(
        &self,
        session_id: String,
        status: dux_core::git::FolderRepoStatus,
        looked: std::time::Instant,
    ) -> Result<bool, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(
            EngineRequest::RecordManagedWorktreeStatus(session_id, status, looked, tx),
            rx,
        )
        .await
    }

    pub(crate) async fn record_folder_repo_status(
        &self,
        session_id: String,
        status: dux_core::git::FolderRepoStatus,
        looked: std::time::Instant,
    ) -> Result<bool, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(
            EngineRequest::RecordFolderRepoStatus(session_id, status, looked, tx),
            rx,
        )
        .await
    }

    /// See [`EngineRequest::SessionOutOfReachReason`].
    pub(crate) async fn session_out_of_reach_reason(
        &self,
        session_id: String,
    ) -> Result<Option<dux_core::prose::Prose>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SessionOutOfReachReason(session_id, tx), rx)
            .await
    }

    /// See [`EngineRequest::StandaloneFolder`].
    pub(crate) async fn standalone_folder(
        &self,
        session_id: String,
    ) -> Result<StandaloneFolderAnswer, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::StandaloneFolder(session_id, tx), rx)
            .await
    }

    /// See [`EngineRequest::DuxCreatedStandaloneFolders`].
    pub(crate) async fn dux_created_standalone_folders(
        &self,
    ) -> Result<Vec<std::path::PathBuf>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::DuxCreatedStandaloneFolders(tx), rx)
            .await
    }

    /// See [`EngineRequest::NewFolderLookup`].
    pub(crate) async fn new_folder_lookup(
        &self,
        name: String,
    ) -> Result<dux_core::agent_job::NewFolderLookup, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::NewFolderLookup(name, tx), rx)
            .await
    }

    /// See [`EngineRequest::RenamePushedProbe`].
    pub(crate) async fn rename_pushed_probe(
        &self,
        session_id: String,
    ) -> Result<Option<dux_core::engine::PushedProbe>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::RenamePushedProbe(session_id, tx), rx)
            .await
    }

    /// See [`EngineRequest::SessionBranchDeleteInputs`].
    pub(crate) async fn session_branch_delete_inputs(
        &self,
        session_id: String,
    ) -> Result<Option<dux_core::engine::BranchDeleteInputs>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SessionBranchDeleteInputs(session_id, tx), rx)
            .await
    }

    pub(crate) async fn session_worktree(
        &self,
        session_id: String,
    ) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SessionWorktree(session_id, tx), rx)
            .await
    }

    /// The repo-root path of project `project_id`, or `None` when the project is
    /// unknown.
    pub(crate) async fn project_path(
        &self,
        project_id: String,
    ) -> Result<Option<String>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ProjectPath(project_id, tx), rx)
            .await
    }

    /// Snapshot the process trees the resource monitor should sample.
    pub(crate) async fn resource_targets(
        &self,
    ) -> Result<Vec<dux_core::worker::ResourceTarget>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ResourceTargets(tx), rx).await
    }

    /// The bootstrap projection for `GET /api/v1/bootstrap`.
    pub(crate) async fn bootstrap(&self) -> Result<dux_core::viewmodel::BootstrapView, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::Bootstrap(tx), rx).await
    }

    /// Snapshot the running providers list, shipped defaults, usage, and save
    /// version for `GET /api/v1/providers`.
    pub(crate) async fn providers(&self) -> Result<dux_core::viewmodel::ProvidersView, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::Providers(tx), rx).await
    }

    /// The projects/sessions/sidebar spine for the thin per-resource reads.
    ///
    /// # Errors
    ///
    /// [`Unanswered`] when the question never reached the engine, or the
    /// engine took it and never answered.
    pub async fn spine(&self) -> Result<dux_core::viewmodel::SpineView, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::Spine(tx), rx).await
    }

    /// The pre-serialized workspace document for `GET /api/v1/workspace`, the same
    /// bytes the push frame carries.
    pub(crate) async fn spine_json(&self) -> Result<String, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SpineJson(tx), rx).await
    }

    /// The session with `id` and the terminals it owns, `None` for an unknown
    /// session id.
    pub(crate) async fn session(&self, id: String) -> Result<Option<SessionRead>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::Session(id, tx), rx).await
    }

    /// Attach a pull request to a session from the raw typed reference, returning the
    /// operation record. A synchronous refusal is `Err` with the engine's message.
    pub(crate) async fn attach_pull_request(
        &self,
        session_id: String,
        raw: String,
        scope: StatusScope,
    ) -> Result<Option<OperationView>, WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(
            EngineRequest::AttachPullRequest(session_id, raw, scope, tx),
            rx,
        )
        .await
    }

    /// See [`EngineRequest::PullRequestBranches`].
    pub(crate) async fn pull_request_branches(
        &self,
        session_id: String,
    ) -> Result<dux_core::viewmodel::PrBranchesView, WireFailure> {
        let (tx, rx) = oneshot::channel();
        self.ask(EngineRequest::PullRequestBranches(session_id, tx), rx)
            .await
    }

    /// Subscribe to config-reload notifications, which the web layer forwards into a
    /// `config.changed` event.
    pub fn subscribe_config_reloads(&self) -> broadcast::Receiver<()> {
        self.config_reload_tx.subscribe()
    }

    /// Subscribe to projects/sessions spine-change notifications, which the web layer
    /// forwards into a coarse `projects.changed` / `sessions.changed` event.
    pub(crate) fn subscribe_spine_changes(&self) -> broadcast::Receiver<SpineChange> {
        self.spine_change_tx.subscribe()
    }

    /// The shared per-PTY input-ownership registry, which the router clones into
    /// `AppState`.
    pub(crate) fn pty_input_owners(&self) -> Arc<PtySizeOwners> {
        Arc::clone(&self.pty_input_owners)
    }

    /// The recent settles of the questions about programs in a worktree.
    pub fn settled_programs(&self) -> &dux_core::folder_programs::SettledLedger {
        &self.settled_programs
    }

    /// The engine's per-worktree registry of operations in flight.
    pub fn worktree_ops(&self) -> &dux_core::worktree_ops::WorktreeOps {
        &self.worktree_ops
    }

    /// The engine's worker channel, for a look a route begins on a thread of its own.
    pub fn worker_tx(&self) -> &std::sync::mpsc::Sender<dux_core::worker::WorkerEvent> {
        &self.worker_tx
    }

    /// The `[server]` limits a reload changes while dux serves. Shared, not copied.
    pub fn live_limits(&self) -> Arc<LiveServerLimits> {
        Arc::clone(&self.live_limits)
    }

    /// This dux's instance id, `None` when it could not be read.
    pub fn instance_id(&self) -> Option<&str> {
        self.instance_id.as_deref()
    }

    /// Where this engine's config and session database live.
    pub fn paths(&self) -> Arc<dux_core::config::DuxPaths> {
        Arc::clone(&self.paths)
    }

    /// Which surface's start checks this engine's reload refuses a file by.
    pub fn reload_surface(&self) -> dux_core::config::Surface {
        self.reload_surface
    }

    /// This engine's (this dux process's) address admission.
    pub(crate) fn admission(&self) -> Arc<crate::auth::admission::Admission> {
        Arc::clone(&self.admission)
    }

    /// The configured preferred editor name for the "open in editor" action;
    /// empty when none is set, and the handler then falls back to the first detected.
    pub(crate) async fn editor_default(&self) -> Result<String, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::EditorDefault(tx), rx).await
    }

    /// Whether a create from the dialog fetches the leading branch first.
    pub(crate) async fn pull_before_create(&self) -> Result<bool, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::PullBeforeCreate(tx), rx).await
    }

    /// The directory the add-project picker should open at.
    pub(crate) async fn browse_start_dir(&self) -> Result<String, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::BrowseStartDir(tx), rx).await
    }

    /// The snapshot the standalone picker's project shortcuts are built from.
    pub(crate) async fn standalone_shortcut_inputs(
        &self,
    ) -> Result<dux_core::standalone_shortcuts::ShortcutInputs, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::StandaloneShortcutInputs(tx), rx)
            .await
    }

    /// Fire-and-forget: ask the engine to recompute changed-files for `worktree`
    /// after an HTTP git mutation.
    pub fn refresh_changed_files(&self, worktree: String) {
        #[cfg(test)]
        self.refresh_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(worktree.clone());
        // `try_send`: a dropped refresh self-heals, because the periodic
        // changed-files poller recomputes the lists on its next pass.
        let _ = self
            .req_tx
            .try_send(EngineRequest::RefreshChangedFiles(worktree));
    }

    /// The worktrees this handle was asked to recompute, in call order.
    /// Test-only (see the field).
    #[cfg(test)]
    pub(crate) fn refresh_requests(&self) -> Vec<String> {
        self.refresh_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// See [`EngineRequest::AdmitManagerRemoval`].
    pub(crate) async fn admit_manager_removal(
        &self,
        project_id: String,
        path: std::path::PathBuf,
        asked: dux_core::worktree_manager::RemovalAsked,
    ) -> Result<Option<dux_core::worktree_manager::RemovalAdmission>, Unanswered> {
        let (reply, rx) = oneshot::channel();
        self.question(
            EngineRequest::AdmitManagerRemoval {
                project_id,
                path,
                asked,
                reply,
            },
            rx,
        )
        .await
    }

    /// See [`EngineRequest::AdmitLeftoverRemoval`].
    pub(crate) async fn admit_leftover_removal(
        &self,
        project_id: String,
        path: std::path::PathBuf,
        delete_branches: Vec<String>,
    ) -> Result<Option<dux_core::leftover_folders::LeftoverAdmission>, Unanswered> {
        let (reply, rx) = oneshot::channel();
        self.question(
            EngineRequest::AdmitLeftoverRemoval {
                project_id,
                path,
                delete_branches,
                reply,
            },
            rx,
        )
        .await
    }

    /// See [`EngineRequest::DestructiveCheck`].
    pub(crate) async fn destructive_check(
        &self,
        path: std::path::PathBuf,
    ) -> Result<dux_core::engine::DestructiveCheck, Unanswered> {
        let (reply, rx) = oneshot::channel();
        self.question(EngineRequest::DestructiveCheck(path, reply), rx)
            .await
    }

    /// The inputs to classify a project's managed worktrees; `None` when the project id
    /// is unknown. The git classification runs off-thread in the caller.
    pub(crate) async fn project_worktree_inputs(
        &self,
        project_id: String,
    ) -> Result<Option<ProjectWorktreeInputs>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ProjectWorktreeInputs(project_id, tx), rx)
            .await
    }

    /// What a delete of `project_id` needs to classify its agents' worktrees
    /// and plan their branches, as of one moment; `None` when the project id
    /// is unknown.
    pub(crate) async fn project_delete_inputs(
        &self,
        project_id: String,
    ) -> Result<Option<ProjectDeleteInputs>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ProjectDeleteInputs(project_id, tx), rx)
            .await
    }

    /// The refusal `command` would meet at admission now; `None` when it would be
    /// admitted.
    pub(crate) async fn wire_admission_refusal(
        &self,
        command: WireCommand,
    ) -> Result<Option<dux_core::operations::InTheWay>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(
            EngineRequest::WireAdmissionRefusal(Box::new(command), tx),
            rx,
        )
        .await
    }

    /// The project list, host policy, per-host git protocols, gh program, gh
    /// availability and worktrees root the pull-request resolver needs.
    pub(crate) async fn pull_request_resolution_inputs(
        &self,
    ) -> Result<PullRequestResolutionInputs, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::PullRequestResolutionInputs(tx), rx)
            .await
    }

    /// A session's startup-command-log context: the dux paths and the session's
    /// owning project id, which a standalone agent has none of. `None` when the
    /// session id is unknown.
    pub(crate) async fn session_startup_log_context(
        &self,
        session_id: String,
    ) -> Result<Option<(dux_core::config::DuxPaths, Option<String>)>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::SessionStartupLogContext(session_id, tx), rx)
            .await
    }

    /// A project's startup-command-log context: the dux paths, present only when the
    /// project id is known. `None` when the project id is unknown.
    pub(crate) async fn project_startup_log_context(
        &self,
        project_id: String,
    ) -> Result<Option<dux_core::config::DuxPaths>, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::ProjectStartupLogContext(project_id, tx), rx)
            .await
    }

    /// The raw `config.toml` text for the config editor, or a plain render when the
    /// file is missing. `Err` on a read failure, so the editor never opens blank.
    pub(crate) async fn read_raw_config(&self) -> Result<RawConfig, NotDone> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ReadRawConfig(tx))
            .await
            .map_err(|_| NotDone::NotSent)?;
        rx.await
            .map_err(|_| NotDone::NoAnswer)?
            .map_err(NotDone::Said)
    }

    /// Validate and write raw `config.toml` text over the file the editor read;
    /// `token` is the one [`Self::read_raw_config`] handed out.
    pub(crate) async fn write_raw_config(
        &self,
        content: String,
        token: Option<String>,
    ) -> Result<(), RawWriteError> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::WriteRawConfig(content, token, tx))
            .await
            .map_err(|_| RawWriteError::NotSent)?;
        rx.await.map_err(|_| RawWriteError::NoAnswer)?
    }

    /// The inputs `dux_core::first_load::plan` needs.
    pub(crate) async fn first_load_inputs(&self) -> Result<FirstLoadInputs, Unanswered> {
        let (tx, rx) = oneshot::channel();
        self.question(EngineRequest::FirstLoadInputs(tx), rx).await
    }

    /// Record `version` as seen. This is the write that makes a dismissal shared
    /// between the web UI and the TUI: one SQLite row, read by both.
    pub(crate) async fn mark_version_seen(&self, version: String) -> Result<(), NotDone> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::MarkVersionSeen(version, tx))
            .await
            .map_err(|_| NotDone::NotSent)?;
        rx.await
            .map_err(|_| NotDone::NoAnswer)?
            .map_err(NotDone::Said)
    }

    /// Whether `hint` may show now; a yes is counted as a showing.
    pub(crate) async fn claim_hint(&self, hint: TeachingHint) -> Result<bool, NotDone> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ClaimHint(hint, tx))
            .await
            .map_err(|_| NotDone::NotSent)?;
        rx.await
            .map_err(|_| NotDone::NoAnswer)?
            .map_err(NotDone::Said)
    }

    /// Forget every teaching hint's count.
    pub(crate) async fn reset_hints(&self) -> Result<(), NotDone> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ResetHints(tx))
            .await
            .map_err(|_| NotDone::NotSent)?;
        rx.await
            .map_err(|_| NotDone::NoAnswer)?
            .map_err(NotDone::Said)
    }
}

/// Everything the first-load gate needs, read off the engine thread in one
/// round-trip.
#[derive(Clone, Debug)]
pub(crate) struct FirstLoadInputs {
    /// The version recorded in SQLite; `None` on a first ever launch.
    pub(crate) last_seen: Option<String>,
    /// This build's display version (`"development"` for a non-release build).
    pub(crate) running: String,
    pub(crate) disable_welcome: bool,
    pub(crate) disable_release_notes: bool,
    /// The dux state directory, where the release-notes cache file lives.
    pub(crate) state_root: std::path::PathBuf,
}

/// Relaunch auto-reopen candidates once at server startup (fresh-server path only,
/// after `bootstrap_engine`); returns the number of launches dispatched.
pub(crate) fn auto_reopen_agents_on_startup(engine: &mut Engine) -> usize {
    let _quiet = dux_core::folder_wait::ask_nothing();
    let candidates = engine.auto_reopen_candidates();
    reopen_at_startup(engine, candidates)
}

/// Dispatch the startup reopen of `candidates`, each as the start dispatches
/// its own; returns the number of launches dispatched.
fn reopen_at_startup(
    engine: &mut Engine,
    candidates: Vec<dux_core::engine::AutoReopenTab>,
) -> usize {
    if candidates.is_empty() {
        return 0;
    }
    dux_core::logger::info(&auto_reopen_log_line(candidates.len()));
    let mut launched = 0;
    for tab in candidates {
        let id = tab.tab_id.as_str().to_string();
        // Built right before its dispatch, so it sees the launches before it.
        let Some(request) = engine.auto_reopen_launch_request(&tab, (24, 80)) else {
            continue;
        };
        match engine.apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        }) {
            // The chokepoint refuses by returning `launched: false`, not an `Err`;
            // log it rather than counting it as a launch.
            Ok(EventReaction::DispatchAgentLaunchView(view)) if view.launched => launched += 1,
            Ok(EventReaction::DispatchAgentLaunchView(view)) => {
                let message = view
                    .status
                    .as_ref()
                    .map_or_else(|| "launch refused".to_string(), |s| s.message.clone());
                dux_core::logger::info(&format!("Auto-reopen skipped for {id}: {message}"));
            }
            Ok(_) => launched += 1,
            Err(err) => {
                dux_core::logger::info(&format!("Auto-reopen dispatch failed for {id}: {err}"));
            }
        }
    }
    launched
}

/// Spawn the engine thread for `dux server`; returns a handle and the thread's join
/// handle. The loop's only exit on this path is the inline `Shutdown` request.
pub fn spawn_engine_thread(engine: Engine) -> (EngineHandle, JoinHandle<()>) {
    spawn_engine_thread_with_console_and_tick(
        engine,
        crate::console::Console::noop(),
        Arc::new(crate::QuitForce::default()),
        TICK,
    )
}

/// Spawn the engine thread with a custom loop tick duration, for tests that do
/// not want to wait out the default 50 ms tick between requests.
pub fn spawn_engine_thread_with_tick(
    engine: Engine,
    tick: Duration,
) -> (EngineHandle, JoinHandle<()>) {
    spawn_engine_thread_with_console_and_tick(
        engine,
        crate::console::Console::noop(),
        Arc::new(crate::QuitForce::default()),
        tick,
    )
}

/// [`spawn_engine_thread`] for `dux server`, whose shutdown progress prints on
/// its console as timestamped lines, the same lines the flip's viewer shows.
pub(crate) fn spawn_engine_thread_with_console(
    engine: Engine,
    console: crate::console::Console,
    quit: Arc<crate::QuitForce>,
) -> (EngineHandle, JoinHandle<()>) {
    spawn_engine_thread_with_console_and_tick(engine, console, quit, TICK)
}

fn spawn_engine_thread_with_console_and_tick(
    mut engine: Engine,
    console: crate::console::Console,
    quit: Arc<crate::QuitForce>,
    tick: Duration,
) -> (EngineHandle, JoinHandle<()>) {
    let (handle, mut ends) = build_actor_channels(&engine);
    ends.tick = tick;
    spawn_global_workers(&mut engine);
    // Startup auto-reopen: dispatched before the loop starts so the loop's very
    // first worker-event drain picks up the launches' results.
    auto_reopen_agents_on_startup(&mut engine);

    let join = thread::spawn(move || {
        // The dedicated thread never asks the loop to exit; the loop stops only on
        // the inline `Shutdown` request, and the engine drops when the thread ends.
        let surface = ServeSurface::DuxServer;
        let _engine = run_engine_loop(
            engine,
            ends,
            ShutdownEcho::Console(console, quit),
            surface,
            || LoopControl::Continue,
        );
    });

    (handle, join)
}

/// Whether handling `req` can change the projected spine. Exhaustive on purpose: a
/// wildcard would answer "changed nothing" for a new variant, so answer `true` when unsure.
fn request_mutates_spine(req: &EngineRequest) -> bool {
    match req {
        // Writers. `ApplyWire` is the named loop chokepoint, and a terminal or tab
        // create adds a row the sidebar renders.
        EngineRequest::ApplyWire(..)
        | EngineRequest::ReloadAfterOwnConfigWrite(..)
        // Hands a project change to a worker; its completion moves the spine
        // again when it is drained.
        | EngineRequest::SaveProjectSetting(..)
        | EngineRequest::SubscribePty(..)
        // Clears attention and starts a pull-request check, as a subscribe
        // from a pane on screen does.
        | EngineRequest::PtyShown(..)
        | EngineRequest::CreateTerminal(..)
        | EngineRequest::CreateProjectTerminal(..)
        | EngineRequest::CreateStandaloneTerminal(..)
        | EngineRequest::CreateTerminalRowTab(..)
        | EngineRequest::CreateAgentTab(..)
        // Starting a dormant tab dispatches a launch and clears its recorded
        // failure, both of which the spine publishes.
        | EngineRequest::StartAgentTab(..)

        // The attach dispatch only mints a pending status op and spawns the lookup
        // worker, whose result pins the PR onto the session view, so lean `true`.
        | EngineRequest::AttachPullRequest(..)

        // Writers of the per-tab activity/attention state that the spine projects:
        // a write lights `typing`, and a viewed ping clears `needs_attention`.
        | EngineRequest::WritePty(..)
        | EngineRequest::NoteViewed(..)
        | EngineRequest::RecordManagedWorktreeStatus(..)
        | EngineRequest::RecordFolderRepoStatus(..)

        // Tears down every PTY and marks the agent sessions Detached, so it is a
        // mutator; the loop handles it inline and then breaks out.
        | EngineRequest::Shutdown(..) => true,

        // Pure projections and instant clones off engine state: nothing here writes.
        EngineRequest::Spine(..)
        | EngineRequest::SpineJson(..)
        | EngineRequest::Session(..)
        | EngineRequest::Bootstrap(..)
        | EngineRequest::Providers(..)
        | EngineRequest::ResourceTargets(..)

        // Lookups: each arm is an `iter().find()` or a `HashMap::get` followed by a
        // clone, so read-only by construction.
        | EngineRequest::TerminalOwnerOf(..)
        | EngineRequest::TerminalRoot(..)
        | EngineRequest::TerminalRowOf(..)
        | EngineRequest::TerminalRowOpen(..)
        | EngineRequest::TabSession(..)
        | EngineRequest::ClosingState(..)
        | EngineRequest::SlotTabId(..)
        | EngineRequest::SessionWorktree(..)
        | EngineRequest::SessionBranchDeleteInputs(..)
        | EngineRequest::PullRequestBranches(..)
        | EngineRequest::RenamePushedProbe(..)
        | EngineRequest::StandaloneFolder(..)
        | EngineRequest::DuxCreatedStandaloneFolders(..)
        | EngineRequest::NewFolderLookup(..)
        | EngineRequest::SessionGitAccess(..)
        | EngineRequest::ManagedWorkingCopies(..)
        | EngineRequest::SessionOutOfReachReason(..)
        | EngineRequest::PtyKeyForPaneId(..)
        | EngineRequest::FileDropDestination(..)
        | EngineRequest::FileDropTreeDestination(..)
        | EngineRequest::FileDropRefreshTarget(..)
        | EngineRequest::ProjectPath(..)
        | EngineRequest::ProjectWorktreeInputs(..)
        | EngineRequest::ProjectDeleteInputs(..)
        | EngineRequest::WireAdmissionRefusal(..)
        // Announces a removal in the worktree registry; no spine row changes
        // until the removal finishes and the listing is asked again.
        | EngineRequest::AdmitManagerRemoval { .. }
        | EngineRequest::AdmitLeftoverRemoval { .. }
        | EngineRequest::DestructiveCheck(..)
        // Asks who drives a row and changes nothing.
        | EngineRequest::AdmitRowChange(..)
        | EngineRequest::SessionStartupLogContext(..)
        | EngineRequest::ProjectStartupLogContext(..)
        | EngineRequest::EditorDefault(..)
        | EngineRequest::BrowseStartDir(..)
        | EngineRequest::PullBeforeCreate(..)
        | EngineRequest::StandaloneShortcutInputs(..)

        // Attach to an already-running PTY, or push bytes at one: neither adds,
        // removes, or restates a spine row (`SubscribeTerminal` never launches).
        | EngineRequest::SubscribeTerminal(..) | EngineRequest::ResizePty(..)

        // A read of a live PTY's grid: it clones two integers and writes nothing.
        | EngineRequest::PtyGridSize(..)

        // Read-only git: a `branch_exists` probe answering "fresh or existing?".
        | EngineRequest::CreateAgentBranchPlan(..)

        // A pure read of what a typed pull request reference needs; the per-project
        // git calls happen on the caller's worker, not here.
        | EngineRequest::PullRequestResolutionInputs(..)

        // Writes that land where the spine does not project: SQLite rows no `SpineView`
        // field reads, a persist-only raw save, and a worker spawn.
        | EngineRequest::NextChangesRev(..)
        | EngineRequest::ConversationReport(..)
        | EngineRequest::MarkVersionSeen(..)
        | EngineRequest::ClaimHint(..)
        | EngineRequest::ResetHints(..)
        | EngineRequest::ReadRawConfig(..)
        | EngineRequest::WriteRawConfig(..)
        | EngineRequest::FirstLoadInputs(..)
        | EngineRequest::RefreshChangedFiles(..)
        // The changed-files failure streak is engine state no `SpineView` field
        // reads; the status it may raise travels the worker lane.
        | EngineRequest::NoteChangedFilesOutcome(..)
        // Writes the agent's branch list, which no `SpineView` field reads.
        | EngineRequest::RecordOfferedBranches(..)
        // Puts a status on the worker lane and touches nothing else.
        | EngineRequest::PostStatus(..)

        // Broadcast on the status channels only. Statuses are their own transport
        // (toasts on the web); no spine field carries them.
        | EngineRequest::EmitStatus(..)
        | EngineRequest::ClearStatus(..)
        | EngineRequest::TakeLateStatusFinals(..)
        | EngineRequest::LateStatusFinalsWaiting(..) => false,
    }
}

/// The browser-facing notice for one reaped PTY, or `None` where the reaping is its own
/// announcement; one builder so both sweeps tell a browser the same thing.
fn prune_wire_status(pruned: &dux_core::engine::PrunedPty) -> Option<WireStatus> {
    match pruned.kind {
        // A last-tab exit detaches the whole agent and is worth a warning; a resume
        // the provider refused quotes the CLI's own reason rather than losing it.
        PrunedPtyKind::Agent if pruned.agent_detached => Some(WireStatus::new(
            "warning",
            dux_core::engine::detached_agent_notice(
                pruned,
                // The browser's own way out: the pane is a click away and the
                // agent's menu is where a fresh run is started.
                "Open the agent to see the full output, or start a fresh session.",
            ),
        )),
        // The tab closed itself on a clean exit. Every closed row is announced,
        // in the sentence the terminal UI's status line says.
        PrunedPtyKind::Agent if pruned.tab_closed => pruned.closed_tab.as_ref().map(|closed| {
            WireStatus::new("info", dux_core::engine::closed_tab_exit_notice(closed))
        }),
        // The tab stays dormant: nothing else on screen distinguishes it from one
        // that was never launched.
        PrunedPtyKind::Agent => Some(WireStatus::new(
            "info",
            dux_core::status_text!["Tab (", n(pruned.label), ") exited."],
        )),
        // The terminal's row is gone from the sidebar in the same breath.
        PrunedPtyKind::Terminal => None,
    }
}

/// How a drained reaction's web-side follow-ups are routed: everything, or only what
/// [`Engine::followup_owner`] assigns to the web while the terminal UI drains too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowupRouting {
    /// Run every follow-up that matches the reaction; the only drainer is this loop.
    RunEverything,
    /// Run only the follow-ups [`Engine::followup_owner`] assigns to the web, because
    /// the terminal UI drains the other half of those reactions.
    ByOrigin,
}

/// What one call to [`EngineService::drain_requests`] did.
pub(crate) struct DrainOutcome {
    /// At least one drained request could move the spine, per the exhaustive
    /// [`request_mutates_spine`].
    mutated: bool,
    /// The request channel closed, or an inline `Shutdown` request asked the loop
    /// to stop.
    stopped: bool,
}

/// Where the request drain prints shutdown progress. This is about printing, not the
/// `Shutdown` request itself, which SIGTERMs every agent wherever it arrives.
#[derive(Clone)]
pub(crate) enum ShutdownEcho {
    /// `dux server`: the progress prints on its console, and a second stop
    /// signal forces the quit through the shared state.
    Console(crate::console::Console, Arc<crate::QuitForce>),
    Silent,
}

/// Everything the engine loop keeps between iterations. The shared maintenance
/// sweeps have exactly one runner per process: whoever drains `worker_rx`.
pub(crate) struct EngineService {
    req_rx: mpsc::Receiver<EngineRequest>,
    /// Routes every status through the shared `KeyedStatusController`, so the web
    /// gets the same auto-clear and pending-to-final behaviour as the TUI.
    status: StatusEmitter,
    config_reload_tx: broadcast::Sender<()>,
    spine_change_tx: broadcast::Sender<SpineChange>,
    workspace_tx: watch::Sender<Option<Arc<WorkspaceDoc>>>,
    shutdown_flag: Arc<AtomicBool>,
    pty_input_owners: Arc<PtySizeOwners>,
    /// The limits every route reads per request; each successful reload stores
    /// its `[server]` values here.
    live_limits: Arc<LiveServerLimits>,
    /// Subscribes waiting for their provider to come up via the worker-event
    /// drain.
    pending: Vec<PendingSubscribe>,
    /// Project settings waiting for their worker's completion, by the id the
    /// dispatch handed out.
    pending_project_saves: std::collections::HashMap<String, PendingProjectSave>,
    /// The session most recently brought to the foreground via a PTY subscribe.
    /// Gates the tight foreground PR check so a reconnect does not re-fire it.
    last_pr_foregrounded: Option<String>,
    /// Change-gated spine check: fingerprints, the cached JSON and the backstop,
    /// seeded from the current state so the first tick emits no spurious change.
    spine_check: SpineCheck,
    /// In-memory spine mutation version, bumped after each spine mutator, so idle
    /// ticks cost no serialize.
    mutation_version: u64,
    /// In-memory streaming-transition version, bumped whenever an agent's time-derived
    /// streaming flag flips, which a mutation counter cannot observe.
    streaming_version: u64,
    /// Per-agent last-seen streaming flag, carried across ticks so transitions can
    /// be detected O(1) without re-deriving history each tick.
    prev_streaming: std::collections::HashMap<String, TabStatus>,
    /// Per-tick snapshot of the engine's needs-attention set, so a set or clear opens
    /// the spine-change gate promptly.
    prev_attention: std::collections::HashSet<TabId>,
    /// Tick counter that throttles the spine fingerprint check.
    tick_count: u64,
    /// True between a raw `config.toml` save and the next reconcile, which a
    /// config-static mutation performs before its own write.
    config_disk_ahead: bool,
    /// Raw `config.toml` saves the config writer thread is still writing, with the
    /// route's reply, answered once it is done.
    pending_raw_saves: Vec<PendingRawSave>,
    /// Config-static changes that came in while a raw save was still being
    /// written: they wait for it, then take the written file on as changes
    /// that arrived after the save do.
    raw_save_waiters: Vec<EngineRequest>,
    raw_reads: RawConfigReads,
    shutdown_echo: ShutdownEcho,
    /// Which way of serving this loop runs for, for the reload's restart warning.
    surface: ServeSurface,
    /// The serve's live Tailscale-mode handle, empty only when nothing is serving.
    tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>>,
}

/// How a config came to be in force, which decides whether a reload's
/// operation records wait on the listener change it causes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConfigArrival {
    /// A reload, which a client may be following.
    Reload,
    /// A raw save's file taken on before a change, which no record follows.
    DiskAdoption,
}

impl EngineService {
    pub(crate) fn new(engine: &Engine, ends: ActorLoopEnds, shutdown_echo: ShutdownEcho) -> Self {
        let ActorLoopEnds {
            req_rx,
            status_tx,
            status_clear_tx,
            status_snapshot_tx,
            events_watchers,
            serving_connections,
            config_reload_tx,
            spine_change_tx,
            workspace_tx,
            shutdown_flag,
            pty_input_owners,
            live_limits,
            tailscale_mode_control,
            tick: _,
        } = ends;
        let spine_check = SpineCheck::new(engine, &pty_input_owners, &workspace_tx);
        let mut service = Self {
            req_rx,
            status: StatusEmitter::new(
                status_tx,
                status_clear_tx,
                status_snapshot_tx,
                events_watchers,
                engine.live_status_keys.clone(),
                engine.operations.clone(),
            )
            .ending_reservations_of(engine.attachments.clone())
            .asking_connections_of(serving_connections),
            config_reload_tx,
            spine_change_tx,
            workspace_tx,
            shutdown_flag,
            pty_input_owners,
            live_limits,
            tailscale_mode_control,
            pending: Vec::new(),
            pending_project_saves: std::collections::HashMap::new(),
            last_pr_foregrounded: None,
            spine_check,
            mutation_version: 0,
            streaming_version: 0,
            prev_streaming: std::collections::HashMap::new(),
            prev_attention: std::collections::HashSet::new(),
            tick_count: 0,
            config_disk_ahead: false,
            pending_raw_saves: Vec::new(),
            raw_save_waiters: Vec::new(),
            raw_reads: RawConfigReads::new(engine.paths.config_path.clone()),
            shutdown_echo,
            surface: ServeSurface::DuxServer,
        };
        // Raised before this server existed, so it waits for the first browser, as a
        // status raised with nobody connected does.
        if let Some(warning) = engine.standing_missing_provider_warning() {
            let _ = service.status.send(WireStatus::from_update(&warning));
        }
        service
    }

    /// Serve as `surface`, for a serve whose way of announcing a config change
    /// differs from `new`'s default.
    #[must_use]
    pub(crate) fn serving_as(mut self, surface: ServeSurface) -> Self {
        self.surface = surface;
        self
    }

    /// Open the spine-change gate for this iteration; the fingerprint compare stays
    /// the precise emit gate, so a broad bump only costs a serialize.
    pub(crate) fn note_mutation(&mut self) {
        self.mutation_version = self.mutation_version.wrapping_add(1);
    }

    /// Send `statuses` to browsers, first publishing the workspace document if
    /// the engine moved, so a status never reaches a browser before the change
    /// it reports: the events socket sends a waiting document ahead of a status.
    fn send_statuses(&mut self, engine: &Engine, statuses: Vec<WireStatus>) {
        if statuses.is_empty() {
            return;
        }
        self.spine_check.check(
            engine,
            self.mutation_version,
            self.streaming_version,
            &self.pty_input_owners,
            &self.spine_change_tx,
            &self.workspace_tx,
        );
        for status in statuses {
            let _ = self.status.send(status);
        }
    }

    /// The web-side follow-ups for one drained reaction, taken by reference because the
    /// terminal UI applies the same reaction by value afterwards.
    pub(crate) fn fanout_reaction(
        &mut self,
        engine: &mut Engine,
        reaction: &EventReaction,
        routing: FollowupRouting,
    ) {
        self.send_statuses(
            engine,
            dux_core::wire::wire_statuses_from_reaction(reaction),
        );
        self.status.note_notices_seen(engine);
        for settle in dux_core::wire::settled_stop_programs(reaction) {
            self.status.announce_stop_programs_settled(settle);
        }
        // `gh_available` and the other GitHub facts ride the bootstrap document, so a flip
        // in any of them rides `config.changed` for clients to refetch it.
        if peek_gh_availability_changed(reaction).is_some() || peeks_bootstrap_moved(reaction) {
            let _ = self.config_reload_tx.send(());
        }
        // A delete's ending looks its own session up in a web pending map and does
        // nothing when the delete was not web-started; its start past the look is routed.
        let begins_here = |view: &dux_core::engine::BeginDeleteSessionView| match routing {
            FollowupRouting::RunEverything => true,
            FollowupRouting::ByOrigin => {
                view.followup_owner() == dux_core::engine::FollowupOwner::Web
            }
        };
        let begun = engine.drive_delete_followup_begun_by(reaction, &begins_here);
        self.send_statuses(engine, begun);
        // The checkout-default-branch inspection produced a Known-default reaction:
        // spawn the switch worker, whose final flows back through the drain above.
        if Self::web_owns(engine, reaction, routing) {
            let checkout = engine.drive_checkout_followup(reaction);
            self.send_statuses(engine, checkout);
            // The add-project "Check Out & Add" switch succeeded: drive the actual
            // project add here. A switch failure already surfaced as a status above.
            let add_project = engine.drive_add_project_followup(reaction);
            self.send_statuses(engine, add_project);
            // A new-agent-from-PR lookup resolved: the web already has the name, so
            // drive the create. A lookup failure already surfaced as a keyed status.
            let pr_followup = engine.drive_pr_lookup_followup(reaction);
            self.send_statuses(engine, pr_followup.statuses);
            for key in pr_followup.clear_keys {
                self.status.clear(key);
            }
            // A clone is ready: add the project and dispatch its agent, whose
            // busy takes over from the clone's, which is dismissed.
            let clone_followup = engine.drive_clone_followup(reaction);
            self.send_statuses(engine, clone_followup.statuses);
            for key in clone_followup.clear_keys {
                self.status.clear(key);
            }
        }

        // A reconnect or force-restart launch reported back: resolve its web op so its
        // busy is replaced by the same-key final. Create-kind finals resolve engine-side.
        let launch_followup = engine.drive_web_launch_followup(reaction);
        self.send_statuses(engine, launch_followup.statuses);
        for key in launch_followup.clear_keys {
            self.status.clear(key);
        }
        // A StatusOp resolved to `Final::Clear`, or a warning withdrawn because
        // what it said is over: dismiss the keyed toast.
        for key in dux_core::wire::cleared_keys(reaction) {
            self.status.withdraw(key);
        }

        // Routed: while the terminal UI drains, a save it asked for is its own to
        // mirror into config.toml, and a browser's is this layer's alone.
        if let EventReaction::ProjectPersistenceOutcome(outcome) = reaction
            && Self::web_owns(engine, reaction, routing)
        {
            self.mirror_project_change(engine, outcome);
        }
    }

    /// A project change was saved, so mirror it into `config.toml` and answer the
    /// browser waiting on it, if one is. A failed save writes nothing here.
    fn mirror_project_change(
        &mut self,
        engine: &mut Engine,
        outcome: &dux_core::engine::ProjectPersistenceOutcome,
    ) {
        let waiting = outcome.status_op_id.as_deref().and_then(|id| {
            engine.pending_web_project_saves.remove(id);
            self.pending_project_saves.remove(id)
        });
        let named = project_setting_named(&outcome.action);
        let config_written = match &outcome.view {
            ProjectPersistenceView::PersistenceFailed { error } => {
                if let Some(waiting) = waiting {
                    let message = match named {
                        Some((setting, project_name)) => dux_core::status_text![
                            "The ",
                            setting,
                            " for project ",
                            q(project_name),
                            " was not saved: the session database could not be written: ",
                            error.as_str(),
                        ],
                        None => StatusText::plain(error.clone()),
                    };
                    // A request that has gone (the browser hung up) cannot be
                    // answered, so the failure goes to the people on screen.
                    if waiting
                        .reply
                        .send(Err(ProjectSaveFailure::NotWritten(
                            message.message().to_string(),
                        )))
                        .is_err()
                    {
                        let _ = self.status.send(WireStatus::new("error", message));
                    }
                }
                return;
            }
            ProjectPersistenceView::Added { .. } => dux_core::engine::ProjectSave::Saved,
            _ => {
                let subject = match named {
                    Some((setting, project_name)) => {
                        dux_core::status_text!["the ", setting, " for project ", q(project_name)]
                    }
                    None => StatusText::plain("the project change"),
                };
                engine.persist_project_change(
                    dux_core::engine::ProjectChange::of(&outcome.action),
                    subject,
                )
            }
        };
        let e = match config_written {
            dux_core::engine::ProjectSave::Saved => {
                if let Some(waiting) = waiting {
                    let _ = waiting.reply.send(Ok(()));
                }
                return;
            }
            dux_core::engine::ProjectSave::NotSaved(e) => e,
            dux_core::engine::ProjectSave::StillWriting(busy) => {
                let busy = WireStatus::from_update(&busy);
                // The followed write's record is under the busy's key.
                let operation = busy.key.clone();
                let _ = self.status.send(busy.clone());
                if let Some(waiting) = waiting {
                    let _ = waiting.reply.send(Err(ProjectSaveFailure::StillWriting {
                        sentence: busy.message,
                        segments: busy.segments,
                        operation,
                    }));
                }
                return;
            }
        };
        let message = match named {
            Some((setting, project_name)) => dux_core::status_text![
                "The ",
                setting,
                " for project ",
                q(project_name),
                " was saved to the database, but config.toml could not be updated, so it can \
                 revert the next time dux starts: ",
                e.clone(),
            ],
            None => StatusText::plain(format!(
                "Saved to the database, but config.toml could not be updated: {e}"
            )),
        };
        // The browser that asked raises this sticky itself, so no status here
        // unless that request is gone.
        if let Some(waiting) = waiting
            && named.is_some()
            && waiting
                .reply
                .send(Err(ProjectSaveFailure::HalfSaved(
                    message.message().to_string(),
                )))
                .is_ok()
        {
            return;
        }
        // SQLite and the portable config now disagree about the same project: sticky,
        // because fixing it means editing config.toml outside anything the toast offers.
        let _ = self
            .status
            .send(WireStatus::keyed("config-write", "error", message).sticky());
    }

    /// Whether the web owns the routable follow-ups for `reaction`.
    fn web_owns(engine: &Engine, reaction: &EventReaction, routing: FollowupRouting) -> bool {
        match routing {
            FollowupRouting::RunEverything => true,
            FollowupRouting::ByOrigin => {
                matches!(
                    engine.followup_owner(reaction),
                    dux_core::engine::FollowupOwner::Web
                )
            }
        }
    }

    /// Tell web clients that config-static state changed, without adopting the config:
    /// the drainer applies it afterwards, and the live limits move in `note_config_applied`.
    pub(crate) fn announce_config_reload(&mut self, engine: &Engine, reaction: &EventReaction) {
        // A config the engine adopted after its own apply failed is already in force:
        // browsers refetch it, and its outcome follows on the reload's key.
        if let Some((before, _, _)) = find_config_adopted(reaction) {
            let _ = self.config_reload_tx.send(());
            if let Some(warning) = server_restart_warning_copy(
                &before.server,
                &engine.config.server,
                ServeSurface::Background,
            ) {
                let _ = self.status.send(WireStatus::new("warning", warning));
            }
            return;
        }
        let Some(config) = peek_apply_reloaded_config(reaction) else {
            return;
        };
        let restart_warning = server_restart_warning_copy(
            &engine.config.server,
            &config.server,
            ServeSurface::Background,
        );
        let _ = self.config_reload_tx.send(());
        // Says only what has happened: the file was read and browsers are refetching,
        // keyed so a failed apply replaces this sentence.
        if !engine.reload_origin.last_reload_was_own() {
            let _ = self.status.send(WireStatus::keyed(
                dux_core::wire::status_keys::CONFIG_RELOAD,
                "info",
                dux_core::config_reload_status::REFRESHING,
            ));
        }
        if let Some(warning) = restart_warning {
            let _ = self.status.send(WireStatus::new("warning", warning));
        }
    }

    /// The reload's follow-up for `dux server` and the flip, whose reload this loop owns;
    /// a config in force after a failed apply gets everything a successful reload owes.
    pub(crate) fn apply_reload_followup(&mut self, engine: &mut Engine, reaction: EventReaction) {
        let adopted = find_config_adopted(&reaction);
        let refused = find_config_reload_refused(&reaction).map(str::to_string);
        if let Some(config) = take_apply_reloaded_config(reaction) {
            let before = engine.config.clone();
            let github_before = engine.github_integration();
            // A reload dux asked for after its own write is nobody's news.
            let quiet = engine.reload_origin.last_reload_was_own();
            let outcome = match engine.apply_reloaded_config(*config) {
                Ok(()) => {
                    if !quiet {
                        let _ = self.status.send(WireStatus::from_update(
                            &dux_core::config_reload_status::applied(),
                        ));
                    }
                    let notes =
                        self.config_in_force(engine, &before, github_before, ConfigArrival::Reload);
                    ConfigReloadOutcome::Applied {
                        notes: notes.into_iter().collect(),
                    }
                }
                Err(e) => {
                    // The engine kept the new config anyway, so it is in
                    // force; the failure is said last, so it holds the line.
                    self.config_in_force(engine, &before, github_before, ConfigArrival::Reload);
                    let error = format!("{e:#}");
                    let _ = self.status.send(WireStatus::from_update(
                        &dux_core::config_reload_status::adopted_but_apply_failed(&error),
                    ));
                    ConfigReloadOutcome::ApplyFailed(error)
                }
            };
            engine.finish_config_reload_operations(&outcome);
        }
        if let Some((before, github_was_enabled, error)) = adopted {
            // The engine applied this config only to drain the commands it had
            // deferred, and left the `gh` probe a reload owes to this apply.
            let github_before = if github_was_enabled {
                dux_core::engine::GithubIntegration::Enabled
            } else {
                dux_core::engine::GithubIntegration::Disabled
            };
            engine.probe_gh_after_reload(github_before);
            self.config_in_force(engine, &before, github_before, ConfigArrival::Reload);
            let _ = self.status.send(WireStatus::from_update(
                &dux_core::config_reload_status::adopted_but_apply_failed(&error),
            ));
            engine.finish_config_reload_operations(&ConfigReloadOutcome::ApplyFailed(error));
        }
        if let Some(reason) = refused {
            engine.finish_config_reload_operations(&ConfigReloadOutcome::Refused(reason));
        }
    }

    /// Take on the file a raw save left ahead of memory, as a reload does: judged by the
    /// serving surface's start check, then in force like any reload. A refused file stays ahead.
    fn adopt_disk_config(&mut self, engine: &mut Engine) -> Result<(), String> {
        let surface = engine.surface.start_surface();
        let reloaded =
            dux_core::config::load_config_for_reload(&engine.paths).map_err(|error| {
                format!(
                    "config.toml was changed outside dux and cannot be loaded, so this change \
                 was not made and the running settings are unchanged. Fix the file, then try \
                 again: {error}"
                )
            })?;
        if let Some(refusal) = reloaded
            .source_text
            .as_str()
            .and_then(|raw| dux_core::config::start_refusal(raw, surface))
            .or_else(|| dux_core::config::log_path_refusal(&reloaded, &engine.paths))
        {
            return Err(format!(
                "config.toml was changed outside dux, and this change was not made because \
                 the running settings cannot take that file on: {refusal} The running \
                 settings are unchanged. Fix the file, then try again."
            ));
        }
        let before = engine.config.clone();
        let github_before = engine.github_integration();
        let applied = engine.apply_reloaded_config(reloaded);
        // In force either way: the engine keeps the config even when its
        // apply fails, as on a reload.
        self.config_in_force(engine, &before, github_before, ConfigArrival::DiskAdoption);
        if let Err(error) = applied {
            let _ = self.status.send(WireStatus::from_update(
                &dux_core::config_reload_status::adopted_but_apply_failed(&format!("{error:#}")),
            ));
        }
        Ok(())
    }

    /// Everything a reload owes the running server once `engine.config` replaces
    /// `before`; answers the restart warning it raised, if any.
    fn config_in_force(
        &mut self,
        engine: &mut Engine,
        before: &dux_core::config::Config,
        github_before: dux_core::engine::GithubIntegration,
        arrival: ConfigArrival,
    ) -> Option<String> {
        engine.retune_pr_sync_after_reload(github_before);
        // Memory now matches disk: any pending raw "Save" has been adopted, so
        // disk is no longer ahead.
        self.config_disk_ahead = false;
        if arrival == ConfigArrival::Reload {
            for pending in &mut self.pending_raw_saves {
                pending.reloads_before_taken_on = pending.reloads_before_taken_on.saturating_sub(1);
            }
        }
        self.live_limits
            .store_from(&engine.config.server, engine.config.source_text.as_str());
        // Signal the web layer that config-static state changed; an `Err` only means no
        // forwarder is listening (e.g. the TUI flip), which is fine.
        let _ = self.config_reload_tx.send(());
        // The `[server]` bind section only takes effect at startup, so warn that a
        // restart is needed for those changes.
        let restart_warning =
            server_restart_warning_copy(&before.server, &engine.config.server, self.surface);
        if let Some(warning) = &restart_warning {
            let _ = self
                .status
                .send(WireStatus::new("warning", warning.clone()));
        }
        // `dux server` has no status line, and its operator reads the console.
        if let ShutdownEcho::Console(console, _) = &self.shutdown_echo
            && let Some(warning) =
                dux_core::control_socket::moved_warning(&before.server, &engine.config.server)
        {
            console.warn(&warning);
        }
        // `[server] tailscale` is live, so a reload that changed it acts rather than
        // warning; the parsed mode is compared, so the same mode changes nothing.
        let next_tailscale = engine.config.server.tailscale_mode();
        if before.server.tailscale_mode() != next_tailscale
            && let Some(control) = self.tailscale_mode_control.get()
        {
            let status = self.status.tx.clone();
            // A reload is not over until the serve has answered, and a change it
            // could not follow is part of how the reload ended.
            let operations = (arrival == ConfigArrival::Reload).then(|| engine.operations.clone());
            if let Some(operations) = &operations {
                operations.listener_change_started();
            }
            control.set_mode_detached(next_tailscale, move |outcome| {
                let report = outcome.report(next_tailscale);
                if let Some(operations) = operations {
                    let problem = outcome
                        .failed()
                        .then(|| report.message.message().to_string());
                    operations.listener_change_done(problem, Instant::now());
                }
                let tone = if report.warning { "warning" } else { "info" };
                // The same key the terminal UI's mode change uses, so one
                // answer per change whichever surface asked for it.
                let _ = status.send(WireStatus::keyed(
                    dux_core::tailscale::MODE_CHANGE_STATUS_KEY,
                    tone,
                    report.message,
                ));
            });
        }
        // The operation record keeps the plain spelling, which the command line
        // prints.
        restart_warning.map(|warning| warning.message().to_string())
    }

    /// Adopt the two live `[server]` limits from a config the drainer has already
    /// applied; the companion seam's post-apply half.
    pub(crate) fn note_config_applied(&self, config: &dux_core::config::Config) {
        self.live_limits
            .store_from(&config.server, config.source_text.as_str());
    }

    /// The shared maintenance sweeps, run by whoever drains `worker_rx`: exactly one runner
    /// per process, since calling them twice would reap PTYs and dispatch removals twice.
    pub(crate) fn run_maintenance(&mut self, engine: &mut Engine) {
        let _quiet = dux_core::folder_wait::ask_nothing();
        // Consume each provider's received-data flag once per tick and stamp the
        // engine's activity map, the single poll site for the web surface.
        engine.poll_pty_activity();

        // Drain attention/progress signals right after activity, so the progress
        // report and any output it produced land in the same tick.
        engine.poll_agent_signals();

        // Re-ask `gh` when the periodic re-check is due. The terminal UI runs this
        // from its own loop, so with the background server on it is not doubled.
        engine.poll_gh_probe_schedule();
        engine.poll_provider_command_schedule();
        // A start waiting on a folder that does not answer goes ahead.
        engine.poll_folder_look_waits();
        engine.poll_start_folders();
        // An agent whose folder answered after the start comes back as the
        // start would have brought it back.
        let late = engine.take_late_reopens();
        reopen_at_startup(engine, late);

        // These compares also run inside `check_spine`; running them here as well
        // preserves this loop's original ordering, and the second call costs nothing.
        self.poll_change_signals(engine);

        // Refresh companion-terminal foreground commands so the spine tracks what runs;
        // bump only when the refresh actually changed a command.
        if engine.refresh_terminal_foregrounds() {
            self.note_mutation();
        }

        // Reap PTYs a delete or close SIGTERMed that have exited or passed their grace
        // deadline, dispatching a deferred worktree removal only now the process is gone.
        let reaped = engine.reap_terminating_ptys();
        for removal in reaped.removals {
            let _busy = engine.dispatch_deferred_worktree_removal(removal);
        }
        // A detach's or a close's spinner is retired by what happened to the child, not
        // by a timer: only the reaper knows whether it went on its own or was forced.
        // A closing row that left, its close over or not, is a change to the document,
        // which goes out ahead of the finals so no final names a row still drawn.
        if reaped.closing_left || !reaped.finals.is_empty() {
            self.note_mutation();
        }
        // A waiting close's busy said again names its tab as the strip reads now.
        let finals: Vec<WireStatus> = reaped
            .finals
            .into_iter()
            .map(dux_core::engine::ResolvedFinal::into_reaction)
            .chain(
                reaped
                    .busies
                    .into_iter()
                    .map(dux_core::engine::EventReaction::Status),
            )
            .flat_map(|reaction| dux_core::wire::wire_statuses_from_reaction(&reaction))
            .collect();
        self.send_statuses(engine, finals);
        // Tabs a recreate stopped start again once the reaper has seen the last of them
        // go, through the same launch followup path as the resume fallbacks below.
        let restarts = engine.sweep_recreate_restarts((24, 80));
        for reaction in restarts.launches {
            self.note_mutation();
            let followup = engine.drive_web_launch_followup(&reaction);
            for status in followup.statuses {
                let _ = self.status.send(status);
            }
            for key in followup.clear_keys {
                self.status.clear(key);
            }
        }
        for outcome in restarts.finals {
            self.note_mutation();
            for status in dux_core::wire::wire_statuses_from_reaction(&outcome.into_reaction()) {
                let _ = self.status.send(status);
            }
        }

        // Resume-fallback sweep, before the exit prune: a `--continue` that came up empty or
        // hung is relaunched fresh here, before the prune would reap it and mark it Detached.
        for reaction in engine.sweep_resume_fallbacks((24, 80)) {
            self.note_mutation();
            let followup = engine.drive_web_launch_followup(&reaction);
            for status in followup.statuses {
                let _ = self.status.send(status);
            }
            for key in followup.clear_keys {
                self.status.clear(key);
            }
        }

        // Reap agent and terminal PTYs whose child exited so they leave the spine,
        // broadcasting a status for each so web clients learn. Bump only on a prune.
        let pruned = engine.prune_exited_ptys();
        if !pruned.is_empty() {
            self.note_mutation();
        }
        for pruned in pruned {
            if let Some(status) = prune_wire_status(&pruned) {
                let _ = self.status.send(status);
            }
        }
    }

    /// Emit what [`Self::run_maintenance`] would have emitted for sweeps another surface
    /// ran, and open the change gate: how a browser hears about an exit while the TUI drains.
    pub(crate) fn note_drained_maintenance(
        &mut self,
        maintenance: &dux_core::background_serve::DrainedMaintenance,
    ) {
        if maintenance.foregrounds_changed || maintenance.closing_left {
            self.note_mutation();
        }
        if maintenance.pruned.is_empty() {
            return;
        }
        self.note_mutation();
        for pruned in &maintenance.pruned {
            if let Some(status) = prune_wire_status(pruned) {
                let _ = self.status.send(status);
            }
        }
    }

    /// One iteration of the web-only servicing, when this layer is not the surface
    /// draining worker events; `dux server` and the flip compose the same pieces.
    pub(crate) fn service_engine_once(
        &mut self,
        engine: &mut Engine,
    ) -> dux_core::background_serve::ServiceOutcome {
        // Before the drain: a change this very turn applies is already one the
        // terminal UI has to be told about.
        self.status.keep_for_terminal_from_now();
        self.resolve_pending_subscribes(engine);
        self.check_spine(engine);
        let drained = self.drain_requests(engine);
        self.tick_statuses();
        dux_core::background_serve::ServiceOutcome {
            mutated: drained.mutated,
            stopped: drained.stopped,
            // Retirement is the companion's own decision, made one level up in
            // the `dux` binary: this type only reports what one iteration did.
            retirement: None,
            statuses: self.status.take_for_terminal(),
        }
    }

    /// Resolve or expire pending subscribes now that providers may have appeared.
    fn resolve_pending_subscribes(&mut self, engine: &mut Engine) {
        let now = Instant::now();
        self.pending.retain_mut(|p| {
            if let Some(client) = engine.providers.get(p.tab_id.as_ref_id()) {
                if let Some(reply) = p.reply.take() {
                    let _ = reply.send(Ok(client.subscribe_with_repaint()));
                }
                false
            } else if !engine.is_in_flight(&InFlightKey::AgentLaunch(p.tab_id.clone())) {
                // The launch worker finished but no provider came up: fail fast with a
                // clear message; the specific error was already broadcast.
                if let Some(reply) = p.reply.take() {
                    let _ = reply.send(Err(format!(
                        "Agent failed to launch for session {}. Check dux.log for details.",
                        p.tab_id
                    )));
                }
                false
            } else if now > p.deadline {
                if let Some(reply) = p.reply.take() {
                    let _ = reply.send(Err("timed out launching agent".to_string()));
                }
                false
            } else {
                true
            }
        });
    }

    /// The two change-detection polls that open the spine gate for state a mutation
    /// counter cannot see; pure reads, so calling them twice is free.
    fn poll_change_signals(&mut self, engine: &Engine) {
        // Open the gate on any attention change; the fingerprint compare stays the
        // precise emit gate.
        poll_attention_transitions(engine, &mut self.prev_attention, &mut self.mutation_version);

        // The `working` flag is time-derived, so this poll bumps `streaming_version`
        // on any flip and the spine check opens on idle-to-working and back.
        poll_streaming_transitions(
            engine,
            &mut self.prev_streaming,
            &mut self.streaming_version,
        );
    }

    /// The projects/sessions spine is signaled via coarse events, checked every few
    /// ticks; a failed send means no web forwarder is listening, which is fine.
    fn check_spine(&mut self, engine: &Engine) {
        self.poll_change_signals(engine);
        self.tick_count = self.tick_count.wrapping_add(1);
        if self
            .tick_count
            .is_multiple_of(u64::from(SPINE_CHECK_TICK_INTERVAL))
        {
            self.spine_check.maybe_check(
                engine,
                self.mutation_version,
                self.streaming_version,
                &self.pty_input_owners,
                &self.spine_change_tx,
                &self.workspace_tx,
            );
        }
    }

    /// Drain every queued engine request.
    pub(crate) fn drain_requests(&mut self, engine: &mut Engine) -> DrainOutcome {
        self.finish_raw_saves();
        let mut mutated = false;
        let mut stopped = false;
        loop {
            // A change that waited for a raw save is handled once the save has
            // landed, ahead of what arrived after it; a new save puts it back
            // in the wait.
            let admitted = if self.pending_raw_saves.is_empty() && !self.raw_save_waiters.is_empty()
            {
                Ok(Some(self.raw_save_waiters.remove(0)))
            } else {
                self.req_rx.try_recv().map(|req| admit_request(engine, req))
            };
            let req = match admitted {
                Ok(Some(req)) => req,
                Ok(None) => continue,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    stopped = true;
                    break;
                }
            };
            if self.waits_for_a_raw_save(&req) {
                self.raw_save_waiters.push(req);
                continue;
            }
            // Decide once for the whole drain by the exhaustive `request_mutates_spine`,
            // which covers the inline arms too; the fingerprint compare stays the emit gate.
            let moves_spine = request_mutates_spine(&req);
            match req {
                EngineRequest::SubscribePty(tab_id, viewed, _, reply) => {
                    handle_subscribe(
                        engine,
                        &mut self.pending,
                        &mut self.last_pr_foregrounded,
                        &mut self.status,
                        Subscribe { tab_id, viewed },
                        reply,
                    );
                }
                EngineRequest::PtyShown(tab_id) => {
                    note_tab_looked_at(engine, &mut self.last_pr_foregrounded, &tab_id);
                }
                EngineRequest::SaveProjectSetting(cmd, origin, reply) => {
                    engine.current_origin = origin;
                    let dispatched = engine.dispatch_project_setting(cmd);
                    engine.current_origin = StatusScope::All;
                    match dispatched {
                        Ok(save_id) => {
                            self.pending_project_saves
                                .insert(save_id, PendingProjectSave { reply });
                        }
                        Err(error) => {
                            let _ = reply.send(Err(ProjectSaveFailure::refused(&error)));
                        }
                    }
                }
                EngineRequest::SpineJson(reply) => {
                    // Serve the loop-local cache (handled here, not in
                    // `handle_request`, which has no access to it).
                    let _ = reply.send(self.spine_check.doc.json.to_string());
                }
                EngineRequest::ReadRawConfig(reply) => self.raw_reads.read(&engine.config, reply),
                EngineRequest::Shutdown(reply) => {
                    // Refuse every later request at once, so its asker hears it was
                    // never sent instead of waiting out the wind-down for no answer,
                    // and `is_stopped` holds by the time the shutdown is acknowledged.
                    self.req_rx.close();
                    // Trip the teardown flag before the wind-down so any PTY forwarders
                    // exit promptly.
                    self.shutdown_flag
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    // SIGTERM the children and mark the agents Detached. Handled here
                    // because it must stop the loop; the background server stays silent.
                    let grace = dux_core::config::shutdown_grace(
                        engine.config.server.shutdown_timeout_seconds,
                    );
                    match &self.shutdown_echo {
                        ShutdownEcho::Console(console, quit) => {
                            crate::wind_down_children(engine, console, grace, quit, |_| {}, || {});
                        }
                        ShutdownEcho::Silent => {
                            engine.shutdown_ptys(grace);
                        }
                    }
                    engine.flush_focused_tab_writes(dux_core::engine::FOCUSED_TAB_FLUSH_BOUND);
                    let _ = reply.send(());
                    stopped = true;
                    break;
                }
                // A config-changing command over a file a raw save left ahead of memory
                // takes the file on first, as a reload does, or is refused saying why.
                EngineRequest::ApplyWire(cmd, reply, origin, followed, asker)
                    if cmd.mutates_config_static() && self.config_disk_ahead =>
                {
                    self.apply_over_a_file_ahead(engine, cmd, reply, origin, followed, asker);
                }
                other => {
                    handle_request(
                        engine,
                        other,
                        &mut self.status,
                        &self.config_reload_tx,
                        &mut self.config_disk_ahead,
                        &mut self.pending_raw_saves,
                        &self.pty_input_owners,
                    );
                }
            }
            if moves_spine {
                mutated = true;
                self.note_mutation();
            }
        }
        DrainOutcome { mutated, stopped }
    }

    /// Whether `req` is a config-static change that waits for a raw save the
    /// writer is still writing, then takes the written file on as one that
    /// arrived after the save; applying it from the older memory would leave
    /// the running settings behind the file.
    fn waits_for_a_raw_save(&self, req: &EngineRequest) -> bool {
        matches!(req, EngineRequest::ApplyWire(cmd, ..) if cmd.mutates_config_static())
            && !self.pending_raw_saves.is_empty()
    }

    /// A config-changing command over a file a raw save left ahead of memory
    /// takes the file on first, as a reload does, or is refused saying why.
    fn apply_over_a_file_ahead(
        &mut self,
        engine: &mut Engine,
        cmd: WireCommand,
        reply: oneshot::Sender<Result<WireCommandOutcome, WireError>>,
        origin: StatusScope,
        operation: Option<Followed>,
        asker: RowAsker,
    ) {
        match self.adopt_disk_config(engine) {
            Ok(()) => handle_request(
                engine,
                EngineRequest::ApplyWire(cmd, reply, origin, operation, asker),
                &mut self.status,
                &self.config_reload_tx,
                &mut self.config_disk_ahead,
                &mut self.pending_raw_saves,
                &self.pty_input_owners,
            ),
            Err(message) => {
                dux_core::logger::warn(&format!("[server] {message}"));
                let _ = reply.send(Err(message.into()));
            }
        }
    }

    /// Answer the raw saves the config writer thread has finished. A save that
    /// wrote leaves the file ahead of memory, unless a reload already took it
    /// on, which a later config-static mutation reconciles before its own write.
    fn finish_raw_saves(&mut self) {
        let mut still_writing = Vec::new();
        for pending in self.pending_raw_saves.drain(..) {
            let result = match pending.done.try_recv() {
                Ok(result) => result.map_err(|failure| raw_write_error(&failure)),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    still_writing.push(pending);
                    continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(RawWriteError::WriterEnded),
            };
            if result.is_ok() && pending.reloads_before_taken_on > 0 {
                self.config_disk_ahead = true;
            }
            let _ = pending.reply.send(result);
        }
        self.pending_raw_saves = still_writing;
    }

    /// Expire a timed-out transient status and broadcast the cleared state to
    /// every connected client. Busy/warning/error are left untouched.
    fn tick_statuses(&mut self) {
        self.status.tick(Instant::now());
    }

    pub(crate) fn drain_held_unwatched(&mut self) -> Vec<KeyedWireStatus> {
        self.status.drain_held_unwatched()
    }

    pub(crate) fn restore_held_unwatched(&mut self, held: Vec<KeyedWireStatus>) {
        self.status.restore_held_unwatched(held);
    }

    #[cfg(test)]
    pub(crate) fn tick_statuses_at(&mut self, now: Instant) {
        self.status.tick(now);
    }
}

/// The shared engine request/drain loop, owning `engine` for its duration and returning
/// it on exit so the flip can resume the TUI around the same live engine.
pub(crate) fn run_engine_loop(
    mut engine: Engine,
    ends: ActorLoopEnds,
    shutdown_echo: ShutdownEcho,
    surface: ServeSurface,
    mut control: impl FnMut() -> LoopControl,
) -> Engine {
    let _quiet = dux_core::folder_wait::ask_nothing();
    let tick = ends.tick;
    let mut svc = EngineService::new(&engine, ends, shutdown_echo);
    svc.surface = surface;
    loop {
        // Caller-driven exit, checked before any work so it takes effect on this tick.
        // PTYs are left untouched; teardown is the caller's responsibility.
        if matches!(control(), LoopControl::Exit) {
            break;
        }

        // Draining worker events may insert a launched provider (AgentLaunchReady)
        // into `engine.providers`, which resolves pending subscribes below.
        while let Ok(event) = engine.worker_rx.try_recv() {
            let reaction = engine.process_worker_event(event);
            // A worker event can move spine state, so bump unconditionally; the
            // fingerprint compare stays the precise emit gate.
            svc.note_mutation();
            svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::RunEverything);

            // A reload worker re-read config.toml; apply it. This consumes `reaction`,
            // so it must be the last use of it in the loop body.
            svc.apply_reload_followup(&mut engine, reaction);
        }

        svc.run_maintenance(&mut engine);
        svc.resolve_pending_subscribes(&mut engine);
        svc.check_spine(&engine);
        let drained = svc.drain_requests(&mut engine);
        if drained.stopped {
            break;
        }
        // Keep the changed-files poller's cadence flag in step with the live PTY count,
        // after both the exit prune and the request drain that launches new PTYs.
        engine.sync_has_active_processes();

        svc.tick_statuses();
        thread::sleep(tick);
    }
    engine
}

/// Whether this reaction (or one nested inside a `Multi`) says GitHub
/// availability flipped, and which way.
fn peek_gh_availability_changed(reaction: &EventReaction) -> Option<bool> {
    match reaction {
        EventReaction::GhAvailabilityChanged { available } => Some(*available),
        EventReaction::Multi(reactions) => reactions.iter().find_map(peek_gh_availability_changed),
        _ => None,
    }
}

/// Whether this reaction (or one nested inside a `Multi`) says the GitHub
/// facts or a setting the bootstrap document carries moved.
fn peeks_bootstrap_moved(reaction: &EventReaction) -> bool {
    match reaction {
        EventReaction::GithubFactsChanged | EventReaction::SettingsChanged => true,
        EventReaction::Multi(reactions) => reactions.iter().any(peeks_bootstrap_moved),
        _ => false,
    }
}

/// Borrow the reloaded `Config` out of a reload follow-up reaction without consuming
/// it, the pre-consume twin of [`take_apply_reloaded_config`].
fn peek_apply_reloaded_config(reaction: &EventReaction) -> Option<&dux_core::config::Config> {
    match reaction {
        EventReaction::ApplyReloadedConfig(config) => Some(config),
        EventReaction::Multi(reactions) => reactions.iter().find_map(peek_apply_reloaded_config),
        _ => None,
    }
}

/// The connection registry of the router serving now. Each router built over
/// the engine puts its own here, and a router that is gone leaves nobody up.
#[derive(Clone, Default)]
pub(crate) struct ServingConnections(
    Arc<std::sync::Mutex<std::sync::Weak<crate::rest_common::ConnectionRegistry>>>,
);

impl ServingConnections {
    fn serve(&self, registry: &Arc<crate::rest_common::ConnectionRegistry>) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::downgrade(registry);
    }

    fn is_live(&self, id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upgrade()
            .is_some_and(|registry| registry.is_live(id))
    }
}

/// Wraps the WS status channels so every status flows through one shared
/// [`KeyedStatusController`], which upserts, snapshots and broadcasts it.
struct StatusEmitter {
    tx: broadcast::Sender<WireStatus>,
    clear_tx: broadcast::Sender<Option<String>>,
    snapshot_tx: watch::Sender<Vec<KeyedWireStatus>>,
    /// How many `/ws/events` connections are up, so the emitter can tell a status
    /// raised into an empty room from one a browser saw.
    watchers: Arc<AtomicUsize>,
    controller: KeyedStatusController,
    /// A keyed final landing here finishes the operation records waiting on its key, since
    /// every final the web raises passes through this emitter (see [`dux_core::operations`]).
    operations: dux_core::operations::Operations,
    /// The engine's attachment registry: a final also ends the reservations
    /// waiting on its key (see [`dux_core::attachments::Life::Key`]).
    attachments: dux_core::attachments::Attachments,
    /// Which connections are still up, so the outcome a route answers to the
    /// connection that asked is shown as a status once that connection is gone.
    connections: ServingConnections,
    /// Statuses for the terminal UI's status line while one services this emitter (`None` for
    /// `dux server`): those raised for every surface by a client with no connection here.
    for_terminal: Option<Vec<WireStatus>>,
    /// The latest generation for each keyed status, so `clear` cannot dismiss a
    /// newer status a concurrent operation placed on the same key.
    generations: std::collections::HashMap<String, Generation>,
}

impl StatusEmitter {
    fn new(
        tx: broadcast::Sender<WireStatus>,
        clear_tx: broadcast::Sender<Option<String>>,
        snapshot_tx: watch::Sender<Vec<KeyedWireStatus>>,
        watchers: Arc<AtomicUsize>,
        live: dux_core::statusline::LiveStatusKeys,
        operations: dux_core::operations::Operations,
    ) -> Self {
        Self {
            operations,
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            tx,
            clear_tx,
            snapshot_tx,
            watchers,
            // The web replays this snapshot on every connect, so a retained final would
            // re-toast forever; the live-key set tells a slow operation from an abandoned one.
            controller: KeyedStatusController::emitting_finals().with_live_keys(live),
            generations: std::collections::HashMap::new(),
        }
    }

    /// Keep `status` for the terminal UI's status line, when one services
    /// this emitter.
    fn keep_for_terminal(&mut self, status: &WireStatus) {
        if let Some(kept) = self.for_terminal.as_mut() {
            kept.push(status.clone());
        }
    }

    /// Start keeping statuses for the terminal UI, which is servicing this
    /// emitter; a no-op once it is.
    fn keep_for_terminal_from_now(&mut self) {
        self.for_terminal.get_or_insert_with(Vec::new);
    }

    /// The statuses kept for the terminal UI since it last asked, from now on
    /// keeping them (a terminal UI is servicing this emitter).
    fn take_for_terminal(&mut self) -> Vec<WireStatus> {
        std::mem::take(self.for_terminal.get_or_insert_with(Vec::new))
    }

    /// End the reservations of `attachments` waiting on a key as its final
    /// lands here.
    fn ending_reservations_of(mut self, attachments: dux_core::attachments::Attachments) -> Self {
        self.attachments = attachments;
        self
    }

    /// Ask `connections` whether a connection is still up.
    fn asking_connections_of(mut self, connections: ServingConnections) -> Self {
        self.connections = connections;
        self
    }

    /// End the operation records and attachment reservations waiting on a
    /// final's key, without showing the final anywhere.
    fn finish_records(&mut self, status: &WireStatus) {
        let tone = StatusTone::from_wire(&status.tone);
        if tone != StatusTone::Busy
            && let Some(key) = status.key.as_deref()
        {
            let (message, segments) = status.for_record();
            self.operations
                .finish_by_key(key, tone, &message, segments.as_deref(), Instant::now());
            self.attachments.finish_key(key);
        }
    }

    /// Upsert the status in the controller, refresh the snapshot, then broadcast it
    /// live. Returns the receivers reached, which every call site discards.
    fn send(&mut self, status: WireStatus) -> usize {
        let tone = StatusTone::from_wire(&status.tone);
        // Before the quiet gate below: a final withheld from the web is still
        // the outcome of the change a client is waiting on.
        self.finish_records(&status);
        // A status quiet on the web already rode back to its caller, so it must not enter
        // the controller or be broadcast; only an info may be withheld.
        if status.quiet_on.web && tone == StatusTone::Info {
            // A keyed final still has a spinner to take down. A sticky busy refuses
            // to go, so the sentence is shown rather than stranding the spinner.
            let stranded = match status.key.clone() {
                Some(key) => !self.clear(key),
                None => false,
            };
            if !stranded {
                return 0;
            }
        }
        let generation = self.controller.set_scoped(
            Instant::now(),
            status.key.clone(),
            tone,
            dux_core::status_text::StatusText::from_parts(
                status.message.clone(),
                status.segments.clone(),
            ),
            status.scope.clone(),
            if status.sticky {
                dux_core::statusline::Stickiness::Sticky
            } else {
                dux_core::statusline::Stickiness::Dismisses
            },
        );
        if let Some(ref k) = status.key {
            self.generations.insert(k.clone(), generation);
        }
        // Nobody is connected, so tell the controller, which holds a bad final for
        // the first client to arrive. This is the one place the web emits.
        if self.watchers.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            self.controller.mark_unwatched(status.key.as_deref());
        }
        let _ = self.snapshot_tx.send(self.controller.snapshot());
        self.tx.send(status).unwrap_or(0)
    }

    /// The held bad finals waiting for the next page, without taking them.
    fn late_finals_waiting(&self) -> usize {
        self.controller.late_finals_waiting()
    }

    fn take_late_finals(&mut self) -> Vec<KeyedWireStatus> {
        let taken = self.controller.take_late_finals();
        if !taken.is_empty() {
            let _ = self.snapshot_tx.send(self.controller.snapshot());
        }
        taken
    }

    /// The keys of the statuses a page that opens now is handed in its snapshot.
    fn open_keys(&self) -> std::collections::HashSet<Option<String>> {
        self.controller
            .snapshot()
            .into_iter()
            .map(|status| status.key)
            .collect()
    }

    /// Mark the engine's one-time messages a connected page has been handed
    /// as said; with nobody connected they wait for the next page to open.
    fn note_notices_seen(&self, engine: &mut Engine) {
        if self.watchers.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            return;
        }
        let open = self.open_keys();
        for notice in engine.unsaid_notices() {
            if open.contains(&notice.key)
                && let Some(key) = notice.key
            {
                engine.notice_shown(&key);
            }
        }
    }

    /// The late finals for a page that opens now, then every one-time message its snapshot
    /// did not carry; each is said once this page has it.
    fn take_late_finals_with_notices(&mut self, engine: &mut Engine) -> Vec<KeyedWireStatus> {
        let mut late = self.take_late_finals();
        let open = self.open_keys();
        for notice in engine.unsaid_notices() {
            let Some(key) = notice.key.clone() else {
                continue;
            };
            if !open.contains(&notice.key) {
                late.push(KeyedWireStatus {
                    key: notice.key,
                    tone: notice.tone.as_wire().to_string(),
                    message: notice.message,
                    segments: notice.segments,
                    scope: notice.scope,
                    sticky: notice.sticky,
                });
            }
            engine.notice_shown(&key);
        }
        late
    }

    fn drain_held_unwatched(&mut self) -> Vec<KeyedWireStatus> {
        self.controller.drain_held_unwatched()
    }

    fn restore_held_unwatched(&mut self, held: Vec<KeyedWireStatus>) {
        self.controller.restore_held_unwatched(Instant::now(), held);
    }

    /// Clear a keyed entry, guarded by the generation the busy was emitted with.
    /// Returns whether it went: a sticky entry refuses to be retired.
    fn clear(&mut self, key: String) -> bool {
        // A keyed operation that ends with nothing to say ends here, with no
        // sentence. A hand-off moved its records to the next key first.
        self.operations
            .finish_by_key(&key, StatusTone::Info, "", None, Instant::now());
        self.attachments.finish_key(&key);
        let generation = self.generations.get(&key).copied();
        if self.controller.clear(&key, generation) {
            self.generations.remove(&key);
            let _ = self.snapshot_tx.send(self.controller.snapshot());
            let _ = self.clear_tx.send(Some(key));
            return true;
        }
        false
    }

    /// [`Self::clear`] for a withdrawn warning, which may be withdrawn after it left the
    /// replay snapshot, so it is also taken down from what waits for the next page.
    fn withdraw(&mut self, key: String) -> bool {
        if self.clear(key.clone()) {
            return true;
        }
        if self.controller.withdraw_unlisted(&key) {
            self.generations.remove(&key);
            let _ = self.snapshot_tx.send(self.controller.snapshot());
            let _ = self.clear_tx.send(Some(key));
            return true;
        }
        false
    }

    /// Tell every browser the questions `settled` names are settled, so each
    /// closes them; it is no status, so nothing is kept or toasted.
    fn announce_stop_programs_settled(&self, settle: &dux_core::folder_programs::Settle) {
        let _ = self.clear_tx.send(Some(settle.key()));
    }

    /// Expire timed-out entries: upgrade a stale Busy to Warning, drop finals past the
    /// replay window, and push cleared keys. `changes.purged` stays in the short-circuit.
    fn tick(&mut self, now: Instant) {
        let changes = self.controller.tick(now, LAUNCH_TIMEOUT);
        if changes.cleared_keys.is_empty()
            && changes.upgraded.is_empty()
            && changes.refreshed.is_empty()
            && changes.purged == 0
        {
            return;
        }
        let _ = self.snapshot_tx.send(self.controller.snapshot());
        for key in changes.cleared_keys {
            let _ = self.clear_tx.send(key);
        }
        // An upgraded busy was re-stamped with a new generation, so the guard's
        // copy is stale: drop it before it can refuse the operation's own clear.
        for up in &changes.upgraded {
            if let Some(key) = &up.key {
                self.generations.remove(key);
            }
        }
        for up in changes.upgraded.into_iter().chain(changes.refreshed) {
            let _ = self.tx.send(WireStatus {
                key: up.key,
                tone: up.tone,
                message: up.message,
                segments: up.segments,
                // An upgraded busy and a refreshed one are never a question.
                ask: None,
                scope: up.scope,
                sticky: up.sticky,
                // A quiet status never reaches the controller, so nothing it
                // hands back here can be one.
                quiet_on: QuietSurfaces::LOUD,
                uncut: None,
            });
        }
    }
}

/// Fingerprint the two halves of the projected spine as `(projects, sessions)` JSON. The
/// sidebar is excluded because it derives from both; terminals fold into their owner's half.
fn fingerprint_halves(spine: &dux_core::viewmodel::SpineView) -> (String, String) {
    // Exhaustive over the owner kinds: a new kind must decide which coarse event
    // its churn belongs to instead of silently signalling nothing.
    let in_sessions_half = |owner: &dux_core::viewmodel::TerminalOwnerView| match owner {
        dux_core::viewmodel::TerminalOwnerView::Session { .. }
        // Owned by nothing, so it belongs to neither half naturally and must be
        // chosen: it rides the sessions half, where the flat sidebar list churns.
        | dux_core::viewmodel::TerminalOwnerView::Standalone { .. } => true,
        dux_core::viewmodel::TerminalOwnerView::Project { .. } => false,
    };
    let (session_terminals, project_terminals): (Vec<_>, Vec<_>) = spine
        .terminals
        .iter()
        .partition(|t| in_sessions_half(&t.owner));
    let (session_closing, project_closing): (Vec<_>, Vec<_>) = spine
        .closing_terminals
        .iter()
        .partition(|t| in_sessions_half(&t.owner));
    let projects = serde_json::to_string(&(&spine.projects, &project_terminals, &project_closing))
        .unwrap_or_else(|_| "[]".to_string());
    let sessions = serde_json::to_string(&(&spine.sessions, &session_terminals, &session_closing))
        .unwrap_or_else(|_| "[]".to_string());
    (projects, sessions)
}

/// Build the spine the web layer serves: the engine projection with the current PTY
/// input owners stamped on each owned agent tab. One build feeds both fingerprint and JSON.
fn owned_spine(engine: &Engine, owners: &PtySizeOwners) -> dux_core::viewmodel::SpineView {
    owned_spine_at(engine, owners).0
}

/// [`owned_spine`] with the ownership epoch its owners are true as of, which the
/// workspace document carries so a browser can order it against a later handover.
fn owned_spine_at(
    engine: &Engine,
    owners: &PtySizeOwners,
) -> (dux_core::viewmodel::SpineView, u64) {
    let mut spine = engine.spine();
    let (map, owners_epoch) = owners.input_owner_records_snapshot();
    if !map.is_empty() {
        for session in &mut spine.sessions {
            overlay_session_input_owners(session, &map);
        }
        // The spine carries terminals flat, so their ownership is one more loop over the
        // same snapshot.
        overlay_terminal_input_owners(&mut spine.terminals, &map);
        overlay_closing_terminal_input_owners(&mut spine.closing_terminals, &map);
    }
    (spine, owners_epoch)
}

/// Stamp the driver of one session's row onto every tab of it, the first included: a
/// device drives a whole row. Shared by every web-served read of a session.
fn overlay_session_input_owners(
    session: &mut dux_core::viewmodel::SessionView,
    owners: &std::collections::HashMap<dux_core::pty_owners::RowKey, OwnerRecord>,
) {
    let row_owner = owners.get(&dux_core::pty_owners::RowKey::Agent(session.id.clone()));
    for tab in &mut session.tabs {
        // A tab still standing alone (claimed before any surface placed it in
        // its row) answers for itself, as the registry does.
        let alone = || owners.get(&dux_core::pty_owners::RowKey::Terminal(tab.id.clone()));
        if let Some(record) = row_owner.or_else(alone) {
            // Stringified so the wire shape matches the `pty.owner` handover frames'
            // `owner` field, which the client compares its socket ids against.
            tab.input_owner = Some(record.conn_id.to_string());
            tab.input_owner_device.clone_from(&record.device);
        }
    }
}

/// Stamp onto every terminal the driver of its row. An ownership flip therefore moves
/// the spine fingerprint, the accepted cost of publishing the driver.
fn overlay_terminal_input_owners(
    terminals: &mut [dux_core::viewmodel::TerminalView],
    owners: &std::collections::HashMap<dux_core::pty_owners::RowKey, OwnerRecord>,
) {
    for terminal in terminals {
        let terminal_row = terminal.row.as_ref().map(|row| row.id.as_str());
        if let Some(record) = terminal_driver(owners, &terminal.id, &terminal.owner, terminal_row) {
            terminal.input_owner = Some(record.conn_id.to_string());
            terminal.input_owner_device.clone_from(&record.device);
        }
    }
}

/// [`overlay_terminal_input_owners`] for the terminals a person closed, which
/// keep their row's driver so a surface can name who drives the row.
fn overlay_closing_terminal_input_owners(
    terminals: &mut [dux_core::viewmodel::ClosingTerminalView],
    owners: &std::collections::HashMap<dux_core::pty_owners::RowKey, OwnerRecord>,
) {
    for terminal in terminals {
        let terminal_row = terminal.row.as_ref().map(|row| row.id.as_str());
        if let Some(record) = terminal_driver(owners, &terminal.id, &terminal.owner, terminal_row) {
            terminal.input_owner = Some(record.conn_id.to_string());
            terminal.input_owner_device.clone_from(&record.device);
        }
    }
}

/// Who drives the row of terminal `id`.
fn terminal_driver<'a>(
    owners: &'a std::collections::HashMap<dux_core::pty_owners::RowKey, OwnerRecord>,
    id: &str,
    owner: &dux_core::viewmodel::TerminalOwnerView,
    terminal_row: Option<&str>,
) -> Option<&'a OwnerRecord> {
    let agent = match owner {
        dux_core::viewmodel::TerminalOwnerView::Session { session_id } => Some(session_id.as_str()),
        dux_core::viewmodel::TerminalOwnerView::Project { .. }
        | dux_core::viewmodel::TerminalOwnerView::Standalone { .. } => None,
    };
    // A terminal still standing alone answers for itself, as the registry does.
    let row = dux_core::pty_owners::RowKey::of(id, agent, terminal_row);
    let alone = dux_core::pty_owners::RowKey::Terminal(id.to_string());
    owners.get(&row).or_else(|| owners.get(&alone))
}

/// The revision of the seed document built at loop start. The watch channel
/// holds `None` until then, so no revision value is reserved as a sentinel.
const FIRST_WORKSPACE_REV: u64 = 1;

/// The workspace document as both consumers read it: one cached serialization with its
/// revision already inside the JSON, plus that revision broken out for the push frame.
pub(crate) struct WorkspaceDoc {
    /// Monotonic within one run of the server, starting at 1; the client resets what
    /// it has applied whenever its events socket reopens.
    pub(crate) rev: u64,
    /// The serialized document, `rev` field included, shared because every client is
    /// handed the same bytes on every change.
    pub(crate) json: Arc<str>,
}

/// Serialize one workspace document with `rev` and `owners_epoch` as top-level fields
/// beside the spine's own. The fallback still carries the rev, which a client can order.
fn serialize_workspace(
    rev: u64,
    owners_epoch: u64,
    spine: &dux_core::viewmodel::SpineView,
) -> Arc<str> {
    #[derive(serde::Serialize)]
    struct Revisioned<'a> {
        rev: u64,
        owners_epoch: u64,
        #[serde(flatten)]
        spine: &'a dux_core::viewmodel::SpineView,
    }
    serde_json::to_string(&Revisioned {
        rev,
        owners_epoch,
        spine,
    })
    .unwrap_or_else(|_| format!("{{\"rev\":{rev}}}"))
    .into()
}

/// Loop-local state for the change-gated spine check: last-seen fingerprints, cached
/// JSON, versions compared, and the backstop. Idle intervals skip the build.
struct SpineCheck {
    prev_projects_fp: String,
    prev_sessions_fp: String,
    /// The cached workspace document: the `GET /api/v1/workspace` body and the pushed
    /// frame's payload, rebuilt only when a half changes or the ownership epoch moves.
    doc: Arc<WorkspaceDoc>,
    /// The ownership epoch `doc` is stamped with. Unchanged owners are restamped
    /// when it moves, or a browser would ignore them as older than a handover it heard.
    doc_owners_epoch: u64,
    /// The `mutation_version` value at the last fingerprint compare.
    last_checked_mutation: u64,
    /// The `streaming_version` value at the last fingerprint compare.
    last_checked_streaming: u64,
    /// The input-ownership generation at the last fingerprint compare. Ownership lives
    /// outside the engine, so this third signal opens the gate for a claim or release.
    last_checked_ownership: u64,
    /// Real ticks accumulated toward the next backstop fire, reset when it fires.
    ticks_since_backstop: u32,
    /// Test-only count of how many times the gate actually ran the serialize, so
    /// "idle intervals serialized zero times" is asserted positively.
    #[cfg(test)]
    fp_call_count: u64,
}

impl SpineCheck {
    /// Build the seed state and publish the seed document, so a client connecting
    /// before any change is handed a real document.
    fn new(
        engine: &Engine,
        owners: &PtySizeOwners,
        workspace_tx: &watch::Sender<Option<Arc<WorkspaceDoc>>>,
    ) -> Self {
        // Read the generation before building the spine, so a claim landing in between
        // reads as newer and the next check re-runs rather than missing it.
        let last_checked_ownership = owners.ownership_generation();
        // One build feeds both the fingerprints and the cache (see `owned_spine`).
        let (spine, doc_owners_epoch) = owned_spine_at(engine, owners);
        let (prev_projects_fp, prev_sessions_fp) = fingerprint_halves(&spine);
        let doc = Arc::new(WorkspaceDoc {
            rev: FIRST_WORKSPACE_REV,
            json: serialize_workspace(FIRST_WORKSPACE_REV, doc_owners_epoch, &spine),
        });
        // `send_replace`, not `send`: `send` fails and drops the value when no receiver
        // is alive, and the long-lived receiver may not exist yet in a test.
        workspace_tx.send_replace(Some(Arc::clone(&doc)));
        Self {
            prev_projects_fp,
            prev_sessions_fp,
            doc,
            doc_owners_epoch,
            last_checked_mutation: 0,
            last_checked_streaming: 0,
            last_checked_ownership,
            ticks_since_backstop: 0,
            #[cfg(test)]
            fp_call_count: 0,
        }
    }

    /// Run the fingerprint compare only when a version moved or the backstop fired, and
    /// on a real change send the matching [`SpineChange`] and rebuild the cached JSON.
    fn maybe_check(
        &mut self,
        engine: &Engine,
        mutation_version: u64,
        streaming_version: u64,
        owners: &PtySizeOwners,
        spine_change_tx: &broadcast::Sender<SpineChange>,
        workspace_tx: &watch::Sender<Option<Arc<WorkspaceDoc>>>,
    ) {
        self.ticks_since_backstop = self
            .ticks_since_backstop
            .saturating_add(SPINE_CHECK_TICK_INTERVAL);
        // Same before-the-build ordering as `new`: a claim racing this check
        // reads as a still-newer generation next interval.
        let ownership_generation = owners.ownership_generation();
        let signalled = mutation_version != self.last_checked_mutation
            || streaming_version != self.last_checked_streaming
            || ownership_generation != self.last_checked_ownership;
        let backstop = self.ticks_since_backstop >= SPINE_BACKSTOP_TICK_INTERVAL;
        if !signalled && !backstop {
            return;
        }
        if backstop {
            self.ticks_since_backstop = 0;
        }
        self.check(
            engine,
            mutation_version,
            streaming_version,
            owners,
            spine_change_tx,
            workspace_tx,
        );
    }

    /// Run the fingerprint compare now, whatever the change signals say, and on a
    /// real change send the matching [`SpineChange`] and rebuild the cached JSON.
    fn check(
        &mut self,
        engine: &Engine,
        mutation_version: u64,
        streaming_version: u64,
        owners: &PtySizeOwners,
        spine_change_tx: &broadcast::Sender<SpineChange>,
        workspace_tx: &watch::Sender<Option<Arc<WorkspaceDoc>>>,
    ) {
        self.last_checked_mutation = mutation_version;
        self.last_checked_streaming = streaming_version;
        // Read before the build, as in `new`.
        self.last_checked_ownership = owners.ownership_generation();
        #[cfg(test)]
        {
            self.fp_call_count += 1;
        }

        // One build feeds both the fingerprints and (below) the cache, so the served
        // JSON cannot describe a different ownership snapshot than the fingerprint.
        let (spine, owners_epoch) = owned_spine_at(engine, owners);
        let (projects_fp, sessions_fp) = fingerprint_halves(&spine);
        let mut spine_changed = false;
        if projects_fp != self.prev_projects_fp {
            self.prev_projects_fp = projects_fp;
            let _ = spine_change_tx.send(SpineChange::Projects);
            spine_changed = true;
        }
        if sessions_fp != self.prev_sessions_fp {
            self.prev_sessions_fp = sessions_fp;
            let _ = spine_change_tx.send(SpineChange::Sessions);
            spine_changed = true;
        }
        // Rebuild the cached document only when a half changed or the ownership epoch
        // moved, so an idle interval publishes nothing and the revision stands still.
        if spine_changed || owners_epoch != self.doc_owners_epoch {
            let rev = self.doc.rev.saturating_add(1);
            self.doc = Arc::new(WorkspaceDoc {
                rev,
                json: serialize_workspace(rev, owners_epoch, &spine),
            });
            self.doc_owners_epoch = owners_epoch;
            workspace_tx.send_replace(Some(Arc::clone(&self.doc)));
        }
    }
}

/// Track the status of every tab with a running program or a moving screen, and bump
/// `*streaming_version` on any change, also one its CLI reported with a still screen.
/// It walks the existing maps, so it allocates only when a status changes.
fn poll_streaming_transitions(
    engine: &Engine,
    prev_streaming: &mut std::collections::HashMap<String, TabStatus>,
    streaming_version: &mut u64,
) {
    let ids = engine
        .pty_activity
        .keys()
        .map(String::as_str)
        .chain(engine.providers.keys().map(TabId::as_str));
    for id in ids {
        let now = engine.tab_status(id);
        if prev_streaming.get(id) != Some(&now) {
            *streaming_version = streaming_version.wrapping_add(1);
            prev_streaming.insert(id.to_string(), now);
        }
    }
    prev_streaming.retain(|id, _| {
        engine.pty_activity.contains_key(id) || engine.providers.contains_key(TabIdRef::new(id))
    });
}

/// Bump `*version` whenever the engine's needs-attention set changed since the last
/// tick, so a set or clear opens the change-gated spine check promptly.
fn poll_attention_transitions(
    engine: &Engine,
    prev_attention: &mut std::collections::HashSet<TabId>,
    version: &mut u64,
) {
    if engine.needs_attention != *prev_attention {
        *version = version.wrapping_add(1);
        prev_attention.clone_from(&engine.needs_attention);
    }
}

fn handle_pty_write(engine: &mut Engine, id: &str, bytes: &[u8]) {
    let wrote = pty_for(engine, id).is_some_and(|client| client.write_bytes(bytes).is_ok());
    if wrote
        && (engine.providers.contains_key(TabIdRef::new(id))
            || engine.companion_terminals.contains_key(id))
    {
        engine.note_pty_write(id, bytes);
    }
}

fn handle_pty_resize(
    engine: &Engine,
    input_owners: &PtySizeOwners,
    id: &str,
    rows: u16,
    cols: u16,
    seq: u64,
) {
    let client = pty_for(engine, id);
    let had_client = client.is_some();
    let outcome = input_owners.apply_grid_in_order(
        id,
        seq,
        rows,
        cols,
        |rows, cols| {
            if let Some(client) = client {
                let _ = client.resize(rows, cols);
            }
        },
        |rows, cols| {
            if had_client {
                dux_core::logger::debug(&format!(
                    "PTY resize seq {seq} for pty {id} was overtaken mid-apply, so the \
                     newer {rows}x{cols} is being re-applied"
                ));
            }
        },
    );
    if matches!(outcome, dux_core::pty_owners::GridApplyOutcome::Dropped) {
        dux_core::logger::debug(&format!(
            "PTY resize seq {seq} for pty {id} dropped: a newer claim's geometry has \
             already reached the child"
        ));
    }
}

/// Who a wire command's statuses go to, and whether a client follows it as an
/// operation.
struct WireOrigin {
    scope: StatusScope,
    operation: Option<Followed>,
    asker: RowAsker,
}

/// The policy `asker`'s change to a driven row is judged under.
fn row_policy(asker: &RowAsker) -> dux_core::attachments::Policy {
    dux_core::attachments::Policy {
        asker: asker.asker(),
        force: asker.forces(),
        ..dux_core::attachments::Policy::default()
    }
}

/// What `req` would change of a row a device may be driving, and who asks. No
/// wildcard arm, so a new request does not build until it is answered for here.
fn request_row_change(req: &EngineRequest) -> Option<(RowChange, &RowAsker)> {
    match req {
        EngineRequest::CreateTerminal(session_id, _, asker, _) => {
            Some((RowChange::Agent(session_id.clone()), asker))
        }
        EngineRequest::CreateTerminalRowTab(row_id, _, asker, _) => {
            Some((RowChange::TerminalRow(row_id.clone()), asker))
        }
        // A new tab is started as it is made.
        EngineRequest::CreateAgentTab(session_id, _, _, asker, _) => {
            Some((RowChange::StartAgent(session_id.clone()), asker))
        }
        EngineRequest::StartAgentTab(tab_id, _, asker, _) => {
            Some((RowChange::StartPty(tab_id.clone()), asker))
        }
        // Opening a terminal socket on a tab that is not running starts it.
        EngineRequest::SubscribePty(tab_id, _, asker, _) => {
            Some((RowChange::OpenPty(tab_id.clone()), asker))
        }
        EngineRequest::AdmitRowChange(change, asker, _) => Some((change.clone(), asker)),

        // Judged command by command inside `Engine::apply_wire`.
        EngineRequest::ApplyWire(..)
        // dux's own reload, and config and project settings.
        | EngineRequest::ReloadAfterOwnConfigWrite(..)
        | EngineRequest::SaveProjectSetting(..)
        | EngineRequest::ReadRawConfig(..)
        | EngineRequest::WriteRawConfig(..)
        // New rows, which nobody drives yet.
        | EngineRequest::CreateProjectTerminal(..)
        | EngineRequest::CreateStandaloneTerminal(..)
        // Pull-request bookkeeping.
        | EngineRequest::AttachPullRequest(..)
        // A terminal socket's own traffic, gated by the ownership record itself: a
        // terminal runs for as long as it exists, so a socket on one starts nothing.
        | EngineRequest::PtyShown(..)
        | EngineRequest::WritePty(..)
        | EngineRequest::ResizePty(..)
        | EngineRequest::PtyGridSize(..)
        | EngineRequest::NoteViewed(..)
        | EngineRequest::SubscribeTerminal(..)
        // Statuses.
        | EngineRequest::EmitStatus(..)
        | EngineRequest::ClearStatus(..)
        | EngineRequest::TakeLateStatusFinals(..)
        | EngineRequest::LateStatusFinalsWaiting(..)
        | EngineRequest::PostStatus(..)
        // Reads, and bookkeeping no row shows.
        | EngineRequest::TerminalOwnerOf(..)
        | EngineRequest::TerminalRoot(..)
        | EngineRequest::TerminalRowOf(..)
        | EngineRequest::TerminalRowOpen(..)
        | EngineRequest::TabSession(..)
        | EngineRequest::ClosingState(..)
        | EngineRequest::SlotTabId(..)
        | EngineRequest::CreateAgentBranchPlan(..)
        | EngineRequest::SessionWorktree(..)
        | EngineRequest::SessionBranchDeleteInputs(..)
        | EngineRequest::RenamePushedProbe(..)
        | EngineRequest::StandaloneFolder(..)
        | EngineRequest::DuxCreatedStandaloneFolders(..)
        | EngineRequest::NewFolderLookup(..)
        | EngineRequest::SessionGitAccess(..)
        | EngineRequest::ManagedWorkingCopies(..)
        | EngineRequest::RecordManagedWorktreeStatus(..)
        | EngineRequest::RecordFolderRepoStatus(..)
        | EngineRequest::SessionOutOfReachReason(..)
        | EngineRequest::NoteChangedFilesOutcome(..)
        | EngineRequest::RecordOfferedBranches(..)
        | EngineRequest::PtyKeyForPaneId(..)
        | EngineRequest::FileDropDestination(..)
        | EngineRequest::FileDropTreeDestination(..)
        | EngineRequest::FileDropRefreshTarget(..)
        | EngineRequest::ProjectPath(..)
        | EngineRequest::ResourceTargets(..)
        | EngineRequest::Bootstrap(..)
        | EngineRequest::Providers(..)
        | EngineRequest::Spine(..)
        | EngineRequest::SpineJson(..)
        | EngineRequest::Session(..)
        | EngineRequest::PullRequestBranches(..)
        | EngineRequest::NextChangesRev(..)
        // The CLI itself reports what its tab shows, which is no device's change.
        | EngineRequest::ConversationReport(..)
        | EngineRequest::EditorDefault(..)
        | EngineRequest::BrowseStartDir(..)
        | EngineRequest::PullBeforeCreate(..)
        | EngineRequest::StandaloneShortcutInputs(..)
        | EngineRequest::RefreshChangedFiles(..)
        | EngineRequest::ProjectWorktreeInputs(..)
        | EngineRequest::ProjectDeleteInputs(..)
        | EngineRequest::WireAdmissionRefusal(..)
        | EngineRequest::AdmitManagerRemoval { .. }
        | EngineRequest::AdmitLeftoverRemoval { .. }
        | EngineRequest::DestructiveCheck(..)
        | EngineRequest::PullRequestResolutionInputs(..)
        | EngineRequest::SessionStartupLogContext(..)
        | EngineRequest::ProjectStartupLogContext(..)
        | EngineRequest::FirstLoadInputs(..)
        | EngineRequest::MarkVersionSeen(..)
        | EngineRequest::ClaimHint(..)
        | EngineRequest::ResetHints(..)
        | EngineRequest::Shutdown(..) => None,
    }
}

/// `req` back when its asker may make the change it asks for, or when it asks
/// for none; otherwise the refusal is answered here and nothing is handed on.
fn admit_request(engine: &mut Engine, req: EngineRequest) -> Option<EngineRequest> {
    let Some((change, asker)) = request_row_change(&req) else {
        return Some(req);
    };
    let asker = asker.clone();
    engine.dispatch_policy = Some(row_policy(&asker));
    let verdict = engine.admit_row_change(&change);
    engine.dispatch_policy = None;
    let Err(driven) = verdict else {
        return Some(req);
    };
    let sentence = driven.to_string();
    asker.refuse(driven.prose());
    let refused = || WireError::of(&anyhow::Error::new(driven.clone()));
    match req {
        EngineRequest::CreateTerminal(_, _, _, reply)
        | EngineRequest::CreateTerminalRowTab(_, _, _, reply)
        | EngineRequest::CreateAgentTab(_, _, _, _, reply) => answer(reply, Err(refused())),
        EngineRequest::StartAgentTab(_, _, _, reply) => answer(reply, Err(refused())),
        EngineRequest::AdmitRowChange(_, _, reply) => answer(reply, Err(driven)),
        EngineRequest::SubscribePty(_, _, _, reply) => answer(reply, Err(sentence)),
        // Only the requests `request_row_change` names a change for get here.
        _ => {}
    }
    None
}

fn handle_apply_wire_request(
    engine: &mut Engine,
    cmd: WireCommand,
    reply: oneshot::Sender<Result<WireCommandOutcome, WireError>>,
    origin: WireOrigin,
    status_tx: &mut StatusEmitter,
    config_reload_tx: &broadcast::Sender<()>,
    config_disk_ahead: &mut bool,
) {
    let mutates_config = cmd.mutates_config_static();
    // A client with no connection here (the command line) is no status surface,
    // so what its change raises for every surface reaches the terminal UI's line too.
    let for_every_surface = matches!(origin.scope, StatusScope::All);
    // A file a raw save left ahead of memory is taken on before this runs,
    // by the loop that owns the reload (`EngineService::adopt_disk_config`).
    debug_assert!(!(mutates_config && *config_disk_ahead));
    // Not the terminal UI: a browser tab when the route vouched for the events
    // connection the request named, otherwise the command line.
    engine.dispatch_policy = Some(dux_core::attachments::Policy {
        requester: origin
            .operation
            .as_ref()
            .and_then(|followed| followed.requester.clone()),
        force: origin.asker.forces()
            || origin
                .operation
                .as_ref()
                .is_some_and(|followed| followed.force_connected),
        accepted: origin
            .operation
            .as_ref()
            .and_then(|followed| followed.accepted_connected.clone()),
        asker: origin.asker.asker(),
    });
    let asker = match &origin.scope {
        StatusScope::Connection(id) => Some(id.clone()),
        StatusScope::All => None,
    };
    engine.current_origin = origin.scope;
    let result = match origin.operation {
        Some(Followed {
            kind: Some(kind),
            answered: true,
            keep_until: Some(until),
            ..
        }) => engine.apply_wire_operation_kept(cmd, kind, until),
        Some(Followed {
            kind: Some(kind),
            answered: false,
            keep_until: Some(until),
            ..
        }) => engine.apply_wire_recorded_kept(cmd, kind, until),
        Some(Followed {
            kind: Some(kind),
            answered: true,
            ..
        }) => engine.apply_wire_operation(cmd, kind),
        Some(Followed {
            kind: Some(kind),
            answered: false,
            ..
        }) => engine.apply_wire_recorded(cmd, kind),
        Some(Followed { kind: None, .. }) | None => engine.apply_wire(cmd),
    }
    .map_err(|e| {
        let error = WireError::of(&e);
        if error.reason == dux_core::answer::Reason::Driven {
            origin.asker.refuse(error.prose());
        }
        error
    });
    engine.current_origin = StatusScope::All;
    engine.dispatch_policy = None;

    if result.is_ok() && mutates_config {
        let _ = config_reload_tx.send(());
    }
    if let Ok(outcome) = &result {
        // A connection that closed or reloaded before this outcome is not
        // there to read its answer, so the status is shown as it would be anyway.
        let listening = asker
            .as_deref()
            .filter(|id| status_tx.connections.is_live(id));
        let answered = answered_to_asker(outcome, listening);
        if let Some(status) = answered {
            status_tx.finish_records(status);
        }
        let shown = outcome.status.iter().filter(|_| answered.is_none());
        for status in shown.chain(outcome.settled.iter()) {
            if for_every_surface && status.scope == StatusScope::All {
                status_tx.keep_for_terminal(status);
            }
            let _ = status_tx.send(status.clone());
        }
    }
    let _ = reply.send(result);
}

/// The status of a change the engine declined, when it is meant for the
/// connection `asker` alone: the route answers that connection with the same
/// sentence, so its stream is not told it again.
/// `asker` is that connection only while it is still up.
fn answered_to_asker<'a>(
    outcome: &'a WireCommandOutcome,
    asker: Option<&str>,
) -> Option<&'a WireStatus> {
    let asker = asker?;
    outcome.not_made.as_ref()?;
    outcome.status.as_ref().filter(|status| {
        matches!(
            StatusTone::from_wire(&status.tone),
            StatusTone::Error | StatusTone::Warning
        ) && matches!(&status.scope, StatusScope::Connection(id) if id == asker)
    })
}

fn handle_attach_pull_request(
    engine: &mut Engine,
    session_id: &str,
    raw: &str,
    origin: StatusScope,
    reply: oneshot::Sender<Result<Option<OperationView>, WireError>>,
    status_tx: &mut StatusEmitter,
) {
    engine.current_origin = origin;
    let result = engine.dispatch_attach_pull_request(session_id, raw);
    engine.current_origin = StatusScope::All;
    let result = match result {
        Ok((op_id, pending)) => {
            // The record waits on the attach's own key, so the final finishes it at the
            // emitter; it opens before the busy goes out.
            engine.open_operation(&op_id, OperationKind::PrAttach);
            for status in
                dux_core::wire::wire_statuses_from_reaction(&EventReaction::Status(pending))
            {
                let _ = status_tx.send(status);
            }
            Ok(engine.operations.peek(&op_id, Instant::now()))
        }
        Err(error) => Err(WireError::of(&error)),
    };
    let _ = reply.send(result);
}

fn handle_create_agent_branch_plan(
    engine: &Engine,
    project_id: &str,
    name: String,
    reply: oneshot::Sender<Option<dux_core::git::CreateAgentBranchPlan>>,
) {
    let repo_path = engine
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .map(|project| project.path.clone());
    if let Some(repo_path) = repo_path {
        std::thread::spawn(move || {
            let plan = dux_core::git::create_agent_branch_preflight(
                std::path::Path::new(&repo_path),
                &name,
            );
            let _ = reply.send(Some(plan));
        });
    } else {
        let _ = reply.send(None);
    }
}

fn first_load_inputs(engine: &Engine) -> FirstLoadInputs {
    let last_seen = match engine.session_store.last_seen_version() {
        Ok(version) => version,
        Err(error) => {
            dux_core::logger::warn(&format!(
                "[server] could not read the last-seen version; treating this \
                 as a first launch: {error:#}"
            ));
            None
        }
    };
    FirstLoadInputs {
        last_seen,
        running: dux_core::display_version().to_string(),
        disable_welcome: engine.config.ui.disable_automated_welcome_screen,
        disable_release_notes: engine.config.ui.disable_release_notes,
        state_root: engine.paths.root.clone(),
    }
}

/// The raw `config.toml` as the editor opens it, with the proof of what was
/// read that its save must carry back.
#[derive(Debug, Clone)]
pub(crate) struct RawConfig {
    pub(crate) content: String,
    /// [`dux_core::config_write::read_token`] of the file as read (or of "no file");
    /// the save is refused unless the file still matches it.
    pub(crate) token: String,
}

/// Why a raw config save did not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawWriteError {
    /// The file changed since the editor read it, so saving would undo that change;
    /// nothing was written and the browser may reload or keep editing.
    Changed(String),
    /// The save carries no token, so it cannot say what it read.
    NoToken(String),
    /// A save dux will not make: invalid TOML, or a change the editor may not make.
    Refused(String),
    /// Another write held the config file's lock for the whole wait, so
    /// nothing was written; the same save can succeed once it ends.
    InTheWay,
    /// dux could not write the file; why, as the system said it.
    NotWritten(String),
    /// dux's config writer thread ended before it wrote the save, so nothing
    /// was written.
    WriterEnded,
    /// The save never reached the engine, so nothing was written.
    NotSent,
    /// The engine took the save and stopped answering, so nobody knows if it
    /// was written.
    NoAnswer,
}

impl std::fmt::Display for RawWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed(message)
            | Self::NoToken(message)
            | Self::Refused(message)
            | Self::NotWritten(message) => f.write_str(message),
            Self::InTheWay => f.write_str(&raw_config_lock_held().plain()),
            Self::WriterEnded => f.write_str(&raw_config_writer_ended().plain()),
            Self::NotSent => std::fmt::Display::fmt(&WireFailure::NotSent, f),
            Self::NoAnswer => std::fmt::Display::fmt(&WireFailure::NoAnswer, f),
        }
    }
}

/// What a raw config save says when another write held the file's lock for
/// the whole wait. That write may be this dux's, another dux's or the
/// command line's, so the sentence does not say whose.
pub(crate) fn raw_config_lock_held() -> dux_core::prose::Prose {
    dux_core::prose::Prose::new()
        .text("Another write to ")
        .name("config.toml")
        .text(
            " was in progress the whole time this save waited, so nothing was saved. Save \
             again in a moment; your edits are still here.",
        )
}

/// What a raw config save says when dux's config writer thread ended before
/// it wrote the save.
pub(crate) fn raw_config_writer_ended() -> dux_core::prose::Prose {
    dux_core::prose::Prose::new()
        .text("The config writer thread ended before it wrote this save, so ")
        .name("config.toml")
        .text(" is unchanged. Restart dux and save again.")
}

/// Why the engine did not do what a request asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotDone {
    /// The engine answered that it could not, with why.
    Said(String),
    /// The request never reached the engine.
    NotSent,
    /// The engine took the request and stopped answering.
    NoAnswer,
}

/// For the log only; a route answers with [`crate::answer::Answer`].
impl std::fmt::Display for NotDone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Said(message) => f.write_str(message),
            Self::NotSent => std::fmt::Display::fmt(&WireFailure::NotSent, f),
            Self::NoAnswer => std::fmt::Display::fmt(&WireFailure::NoAnswer, f),
        }
    }
}

/// What the raw editor is told when the file moved under it.
// backtick-ok: an HTTP refusal of the raw config editor's save, not a status.
const RAW_CONFIG_CHANGED: &str = "config.toml changed on disk since you opened it (a `dux \
     config set`, a blocked address, or another editor), and saving would undo that change, \
     so nothing was saved. Reload the file to see it as it is now (your edits here are \
     discarded), or keep editing and copy what you need first.";

/// Why a raw save's write stopped before it wrote anything, raised from inside
/// the write so the save tells the cases apart by type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawEditStop {
    /// The file moved since the editor read it.
    Changed,
    /// The edit sets, changes or clears the web password.
    PasswordEdit,
}

impl std::fmt::Display for RawEditStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Changed => RAW_CONFIG_CHANGED,
            Self::PasswordEdit => PASSWORD_EDIT_REFUSAL,
        })
    }
}

impl std::error::Error for RawEditStop {}

/// Reads of the raw `config.toml` for the browser's editor, made off the
/// engine's loop, which every request goes through, on at most one thread at a
/// time: a read asked for while one is under way waits for it and is then read
/// afresh, so reads against a disk that never answers do not pile up threads.
struct RawConfigReads {
    path: std::path::PathBuf,
    queue: Arc<std::sync::Mutex<RawReadQueue>>,
    /// The builder of the reading thread.
    thread: fn() -> thread::Builder,
}

type RawConfigReply = oneshot::Sender<Result<RawConfig, String>>;

#[derive(Default)]
struct RawReadQueue {
    waiting: Vec<RawConfigReply>,
    /// The newest request's render of the engine's config, which a missing
    /// file answers with.
    plain: String,
    /// Whether a thread is reading, and so answers what is waiting.
    reading: bool,
}

impl RawConfigReads {
    fn new(path: std::path::PathBuf) -> Self {
        Self {
            path,
            queue: Arc::default(),
            thread: || thread::Builder::new().name("dux-raw-config-read".to_owned()),
        }
    }

    /// Queue `reply` for the next read; when no thread is reading, start one,
    /// and answer every waiting reply with the reason when it cannot be started.
    fn read(&self, config: &dux_core::config::Config, reply: RawConfigReply) {
        // A caller that is already gone is not worth a slot or a read.
        if reply.is_closed() {
            return;
        }
        let plain = dux_core::config_write::render_config_plain(config);
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.waiting.push(reply);
        queue.plain = plain;
        if queue.reading {
            return;
        }
        let shared = Arc::clone(&self.queue);
        let path = self.path.clone();
        match (self.thread)().spawn(move || answer_raw_reads(&shared, &path)) {
            Ok(_) => queue.reading = true,
            Err(error) => {
                let why = error.to_string();
                for reply in queue.waiting.drain(..) {
                    let _ = reply.send(Err(why.clone()));
                }
            }
        }
    }
}

/// Read the file for everything waiting, again for what came in meanwhile,
/// until nothing waits.
fn answer_raw_reads(queue: &std::sync::Mutex<RawReadQueue>, path: &std::path::Path) {
    drain_raw_reads(queue, |plain| read_raw_config_file(path, plain));
}

/// Drain the queue for the reading thread; `read` is asked for each batch of
/// replies and a panic in it must not leave the queue marked as reading.
fn drain_raw_reads(
    queue: &std::sync::Mutex<RawReadQueue>,
    mut read: impl FnMut(String) -> Result<RawConfig, String>,
) {
    let mut reading = ReadingThread {
        queue,
        handed_over: false,
    };
    loop {
        let (waiting, plain) = {
            let mut queue = queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Callers that went away while they waited are not worth a read.
            queue.waiting.retain(|reply| !reply.is_closed());
            if queue.waiting.is_empty() {
                queue.reading = false;
                reading.handed_over = true;
                return;
            }
            (
                std::mem::take(&mut queue.waiting),
                std::mem::take(&mut queue.plain),
            )
        };
        let read = read(plain);
        for reply in waiting {
            let _ = reply.send(read.clone());
        }
    }
}

/// Takes `reading` down if the reading thread unwinds, so the next request
/// starts a thread instead of queueing behind one that is gone.
struct ReadingThread<'a> {
    queue: &'a std::sync::Mutex<RawReadQueue>,
    /// Set by the drain's own exit, which clears `reading` under the same lock.
    handed_over: bool,
}

impl Drop for ReadingThread<'_> {
    fn drop(&mut self) {
        if self.handed_over {
            return;
        }
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        queue.reading = false;
        // Nobody is left to answer them: dropping the replies makes each
        // caller's await fail rather than wait for a thread that is gone.
        queue.waiting.clear();
    }
}

fn read_raw_config_file(path: &std::path::Path, plain: String) -> Result<RawConfig, String> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(RawConfig {
            token: dux_core::config_write::read_token(Some(&raw)),
            content: raw,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(RawConfig {
            content: plain,
            token: dux_core::config_write::read_token(None),
        }),
        Err(error) => Err(error.to_string()),
    }
}

/// Carry out one request the engine loop does not handle inline.
#[expect(
    clippy::too_many_lines,
    reason = "one delegating arm per engine request kind; splitting the match needs a catch-all \
              arm, which gives up the compile-time check that every request kind is handled"
)]
fn handle_request(
    engine: &mut Engine,
    req: EngineRequest,
    status_tx: &mut StatusEmitter,
    config_reload_tx: &broadcast::Sender<()>,
    // `true` when a raw `config.toml` save has landed on disk but has not been adopted
    // into `engine.config`; loop-local because only the web surface writes raw config.
    config_disk_ahead: &mut bool,
    // The raw `config.toml` saves the config writer thread is still writing, with
    // the route's reply, answered by the loop once the writer is done.
    raw_saves: &mut Vec<PendingRawSave>,
    // The shared input-ownership registry, so the `Spine` and `Session` reads carry
    // the same `input_owner` overlay the cached document does.
    input_owners: &PtySizeOwners,
) {
    let _quiet = dux_core::folder_wait::ask_nothing();
    match req {
        EngineRequest::ApplyWire(cmd, reply, origin, operation, asker) => {
            handle_apply_wire_request(
                engine,
                cmd,
                reply,
                WireOrigin {
                    scope: origin,
                    operation,
                    asker,
                },
                status_tx,
                config_reload_tx,
                config_disk_ahead,
            );
        }
        EngineRequest::ReloadAfterOwnConfigWrite(reply) => {
            engine.reload_after_own_config_write(|engine| {
                handle_apply_wire_request(
                    engine,
                    WireCommand::ReloadConfig {},
                    reply,
                    WireOrigin {
                        scope: StatusScope::All,
                        operation: None,
                        asker: RowAsker::default(),
                    },
                    status_tx,
                    config_reload_tx,
                    config_disk_ahead,
                );
            });
        }
        EngineRequest::EmitStatus(status) => {
            let _ = status_tx.send(status);
        }
        EngineRequest::ClearStatus(key) => {
            status_tx.clear(key);
        }
        EngineRequest::TakeLateStatusFinals(reply) => {
            answer(reply, status_tx.take_late_finals_with_notices(engine));
        }
        EngineRequest::LateStatusFinalsWaiting(reply) => {
            answer(reply, status_tx.late_finals_waiting());
        }
        EngineRequest::AttachPullRequest(session_id, raw, origin, reply) => {
            handle_attach_pull_request(engine, &session_id, &raw, origin, reply, status_tx);
        }
        // SubscribePty is handled inline in the loop (it needs `&mut pending`),
        // and PtyShown with it (it needs the loop's foreground memory).
        EngineRequest::SubscribePty(..) => unreachable!("SubscribePty handled in the loop"),
        EngineRequest::PtyShown(_) => unreachable!("PtyShown handled in the loop"),
        // Handled inline in the loop (it needs the pending project saves).
        EngineRequest::SaveProjectSetting(..) => {
            unreachable!("SaveProjectSetting handled in the loop")
        }
        // Shutdown is handled inline in the loop (it must stop the thread).
        EngineRequest::Shutdown(_) => unreachable!("Shutdown handled in the loop"),
        EngineRequest::WritePty(id, bytes) => handle_pty_write(engine, &id, &bytes),
        EngineRequest::ResizePty(id, rows, cols, seq) => {
            handle_pty_resize(engine, input_owners, &id, rows, cols, seq);
        }
        EngineRequest::PtyGridSize(id, reply) => {
            answer(
                reply,
                pty_for(engine, &id).and_then(dux_core::pty::PtyClient::grid_size),
            );
        }
        // The engine gates on the id resolving to a real agent tab, so a stale or
        // companion-terminal id never accumulates a junk `agent_viewed` entry.
        EngineRequest::NoteViewed(id) => engine.note_agent_viewed_if_known(&id),
        EngineRequest::SubscribeTerminal(id, reply) => {
            answer(reply, subscribe_terminal(engine, &id));
        }
        EngineRequest::CreateTerminal(session_id, ticket, _, reply) => {
            let owner = dux_core::model::TerminalOwner::Session(session_id);
            answer(
                reply,
                create_owned_terminal(engine, &owner, ticket.as_ref()),
            );
        }
        EngineRequest::CreateProjectTerminal(project_id, ticket, reply) => {
            let owner = dux_core::model::TerminalOwner::Project(project_id);
            answer(
                reply,
                create_owned_terminal(engine, &owner, ticket.as_ref()),
            );
        }
        EngineRequest::CreateStandaloneTerminal(ticket, reply) => {
            let owner = dux_core::model::TerminalOwner::Standalone;
            answer(
                reply,
                create_owned_terminal(engine, &owner, ticket.as_ref()),
            );
        }
        EngineRequest::TerminalOwnerOf(id, reply) => answer(reply, terminal_owner_of(engine, &id)),
        EngineRequest::TerminalRoot(id, reply) => answer(reply, terminal_root(engine, &id)),
        EngineRequest::CreateTerminalRowTab(row_id, ticket, _, reply) => {
            answer(
                reply,
                create_terminal_row_tab_request(engine, &row_id, ticket.as_ref()),
            );
        }
        EngineRequest::TerminalRowOf(id, reply) => {
            answer(reply, engine.terminal_row_id(&id).map(str::to_string));
        }
        EngineRequest::TerminalRowOpen(id, reply) => {
            answer(reply, engine.terminal_rows.get(&id).is_some());
        }
        EngineRequest::CreateAgentTab(session_id, provider, ticket, _, reply) => {
            answer(
                reply,
                create_agent_tab_request(engine, &session_id, provider, ticket.as_ref()),
            );
        }
        EngineRequest::StartAgentTab(tab_id, ticket, _, reply) => {
            answer(
                reply,
                start_agent_tab_request(engine, &tab_id, ticket.as_ref()),
            );
        }
        // Refused ones never get here: `admit_request` answers them.
        EngineRequest::AdmitRowChange(change, asker, reply) => {
            engine.dispatch_policy = Some(row_policy(&asker));
            let folders = engine.admit_write(&change);
            engine.dispatch_policy = None;
            answer(reply, folders);
        }
        EngineRequest::SlotTabId(session_id, reply) => {
            answer(reply, slot_tab_id(engine, &session_id));
        }
        EngineRequest::TabSession(tab_id, reply) => answer(reply, tab_session(engine, &tab_id)),
        EngineRequest::ClosingState(id, reply) => {
            answer(reply, engine.closing_state(&id).cloned());
        }
        EngineRequest::CreateAgentBranchPlan(project_id, name, reply) => {
            handle_create_agent_branch_plan(engine, &project_id, name, reply);
        }
        EngineRequest::PtyKeyForPaneId(pane_id, reply) => {
            answer(reply, engine.pty_key_for_pane_id(&pane_id));
        }
        EngineRequest::FileDropDestination(pty_id, reply) => {
            let destination = match engine.file_drop_refusal(&pty_id) {
                Some(refusal) => Err(refusal),
                None => Ok(engine.file_drop_destination(&pty_id)),
            };
            answer(reply, destination);
        }
        EngineRequest::FileDropTreeDestination(pty_id, dir, reply) => {
            let destination = match engine.file_drop_refusal(&pty_id) {
                Some(refusal) => Err(refusal),
                None => Ok(engine.file_drop_tree_destination(&pty_id, &dir)),
            };
            answer(reply, destination);
        }
        EngineRequest::FileDropRefreshTarget(pty_id, reply) => {
            answer(reply, engine.file_drop_refresh_target(&pty_id));
        }
        EngineRequest::SessionWorktree(id, reply) => answer(reply, session_worktree(engine, &id)),
        EngineRequest::SessionBranchDeleteInputs(session_id, reply) => {
            answer(reply, engine.branch_delete_inputs(&session_id));
        }
        EngineRequest::RenamePushedProbe(session_id, reply) => {
            answer(reply, engine.rename_pushed_probe(&session_id));
        }
        EngineRequest::StandaloneFolder(session_id, reply) => {
            let folder = engine
                .sessions
                .iter()
                .find(|session| session.id == session_id)
                .map_or(StandaloneFolderAnswer::UnknownSession, |session| {
                    session
                        .folder_path()
                        .map_or(StandaloneFolderAnswer::InWorktree, |path| {
                            StandaloneFolderAnswer::Folder {
                                path: path.to_string(),
                                created_by_dux: session.workspace.folder_created_by_dux(),
                                others: engine.other_agents(&session_id),
                            }
                        })
                });
            answer(reply, folder);
        }
        EngineRequest::DuxCreatedStandaloneFolders(reply) => {
            answer(reply, engine.dux_created_standalone_folders());
        }
        EngineRequest::NewFolderLookup(name, reply) => {
            answer(reply, engine.new_folder_lookup(&name));
        }
        EngineRequest::PullRequestBranches(session_id, reply) => {
            answer(
                reply,
                engine
                    .pull_request_branches(&session_id)
                    .map_err(|err| WireError {
                        message: format!("{err:#}"),
                        ..WireError::of(&err)
                    }),
            );
        }
        EngineRequest::NoteChangedFilesOutcome(session_id, outcome) => {
            engine.post_changed_files_outcome(&session_id, outcome);
        }
        EngineRequest::RecordOfferedBranches(session_id, names) => {
            engine.record_offered_branches(&session_id, &names);
        }
        EngineRequest::PostStatus(status) => engine.post_status(status),
        EngineRequest::SessionOutOfReachReason(session_id, reply) => {
            answer(reply, out_of_reach_reason(engine, &session_id));
        }
        EngineRequest::SessionGitAccess(session_id, reply) => {
            answer(reply, session_git_access(engine, &session_id));
        }
        EngineRequest::ManagedWorkingCopies(session_ids, reply) => {
            answer(reply, engine.managed_working_copies(&session_ids));
        }
        EngineRequest::RecordManagedWorktreeStatus(session_id, status, looked, reply) => {
            answer(
                reply,
                engine.record_managed_worktree_status(&session_id, status, looked),
            );
        }
        EngineRequest::RecordFolderRepoStatus(session_id, status, looked, reply) => {
            answer(
                reply,
                engine.record_folder_repo_status(&session_id, status, looked),
            );
        }
        EngineRequest::ProjectPath(project_id, reply) => {
            answer(reply, project_path(engine, &project_id));
        }
        EngineRequest::ResourceTargets(reply) => answer(reply, engine.resource_monitor_targets()),
        EngineRequest::Bootstrap(reply) => answer(reply, engine.bootstrap()),
        EngineRequest::Providers(reply) => answer(reply, engine.providers_view()),
        EngineRequest::Spine(reply) => answer(reply, owned_spine(engine, input_owners)),
        // SpineJson is handled inline in the loop (it serves the loop-local cache).
        EngineRequest::SpineJson(_) => unreachable!("SpineJson handled in the loop"),
        EngineRequest::Session(id, reply) => {
            answer(reply, session_with_terminals(engine, input_owners, &id));
        }
        EngineRequest::NextChangesRev(session_id, reply) => {
            answer(reply, next_changes_rev(engine, &session_id));
        }
        EngineRequest::ConversationReport(report) => engine.accept_socket_report(&report),
        EngineRequest::EditorDefault(reply) => answer(reply, engine.config.editor.default.clone()),
        EngineRequest::BrowseStartDir(reply) => answer(reply, browse_start_dir(engine)),
        EngineRequest::PullBeforeCreate(reply) => answer(
            reply,
            engine.config.defaults.pull_before_creating_agent_by_default,
        ),
        EngineRequest::StandaloneShortcutInputs(reply) => {
            answer(reply, engine.standalone_shortcut_inputs());
        }
        // Spawn the off-thread refresh unconditionally; a result for a worktree that is
        // not the watched one is dropped by `events.rs`.
        EngineRequest::RefreshChangedFiles(worktree) => {
            engine.spawn_changed_files_refresh(std::path::PathBuf::from(worktree));
        }
        EngineRequest::PullRequestResolutionInputs(reply) => {
            answer(reply, pull_request_resolution_inputs(engine));
        }
        EngineRequest::DestructiveCheck(path, reply) => {
            answer(reply, engine.destructive_check(&path));
        }
        EngineRequest::AdmitManagerRemoval {
            project_id,
            path,
            asked,
            reply,
        } => answer(
            reply,
            engine.admit_manager_removal(&project_id, &path, asked),
        ),
        EngineRequest::AdmitLeftoverRemoval {
            project_id,
            path,
            delete_branches,
            reply,
        } => answer(
            reply,
            engine.admit_leftover_removal(&project_id, &path, delete_branches),
        ),
        EngineRequest::ProjectWorktreeInputs(project_id, reply) => {
            answer(reply, project_worktree_inputs(engine, &project_id));
        }
        EngineRequest::ProjectDeleteInputs(project_id, reply) => {
            let inputs =
                project_worktree_inputs(engine, &project_id).map(|worktrees| ProjectDeleteInputs {
                    worktrees,
                    branches: engine.project_delete_branches(&project_id),
                });
            answer(reply, inputs);
        }
        EngineRequest::WireAdmissionRefusal(command, reply) => {
            answer(reply, engine.wire_admission_refusal(&command));
        }
        EngineRequest::SessionStartupLogContext(session_id, reply) => {
            answer(reply, session_startup_log_context(engine, &session_id));
        }
        EngineRequest::ProjectStartupLogContext(project_id, reply) => {
            answer(reply, project_startup_log_context(engine, &project_id));
        }
        EngineRequest::ReadRawConfig(_) => unreachable!("ReadRawConfig handled in the loop"),
        EngineRequest::WriteRawConfig(content, token, reply) => {
            match write_raw_config_on_engine(engine, &content, token.as_deref()) {
                Ok(done) => raw_saves.push(PendingRawSave {
                    done,
                    reply,
                    // The config writer runs this write only once a running
                    // reload's barrier lets go, so that reload read the file
                    // before it; the reload after it is the first to read it.
                    reloads_before_taken_on: if engine.reloading { 2 } else { 1 },
                }),
                Err(error) => answer(reply, Err(error)),
            }
        }
        EngineRequest::FirstLoadInputs(reply) => answer(reply, first_load_inputs(engine)),
        EngineRequest::MarkVersionSeen(version, reply) => {
            answer(reply, mark_version_seen(engine, &version));
        }
        EngineRequest::ClaimHint(hint, reply) => {
            let limit = engine.config.ui.hint_toast_limit;
            let claimed = dux_core::hints::claim_showing(&engine.session_store, hint, limit);
            answer(reply, claimed.map_err(|err| format!("{err:#}")));
        }
        EngineRequest::ResetHints(reply) => {
            let reset = dux_core::hints::reset_showings(&engine.session_store);
            answer(reply, reset.map_err(|err| format!("{err:#}")));
        }
    }
}

/// Send `value` on a request's reply channel. A requester that stopped waiting
/// dropped its receiver, and nothing is owed to it.
fn answer<T>(reply: oneshot::Sender<T>, value: T) {
    let _ = reply.send(value);
}

/// Attach to an already running companion terminal; an unknown id is an
/// error, never a spawn.
fn subscribe_terminal(engine: &Engine, terminal_id: &str) -> Result<PtySubscription, String> {
    match engine.companion_terminals.get(terminal_id) {
        Some(terminal) => Ok(terminal.client.subscribe_with_repaint()),
        None => Err("unknown terminal".to_string()),
    }
}

/// Create a terminal for `owner`, followed by `ticket` when the client follows it.
/// Headless spawn at 24x80; the first attaching client resizes it.
fn create_owned_terminal(
    engine: &mut Engine,
    owner: &dux_core::model::TerminalOwner,
    ticket: Option<&OperationTicket>,
) -> Result<(String, String), WireError> {
    create_terminal_operation(engine, owner, ticket, |engine| match owner {
        dux_core::model::TerminalOwner::Session(session_id) => {
            engine.create_companion_terminal(session_id, 24, 80)
        }
        dux_core::model::TerminalOwner::Project(project_id) => {
            engine.create_project_terminal(project_id, 24, 80)
        }
        dux_core::model::TerminalOwner::Standalone => engine.create_standalone_terminal(24, 80),
    })
}

/// Add a tab to terminal row `row_id`, followed by `ticket` when the client
/// follows it, admitted as a new terminal of the row's owner is.
fn create_terminal_row_tab_request(
    engine: &mut Engine,
    row_id: &str,
    ticket: Option<&OperationTicket>,
) -> Result<(String, String), WireError> {
    let Some(owner) = engine
        .terminal_rows
        .get(row_id)
        .map(|row| row.owner.clone())
    else {
        return engine
            .create_terminal_row_tab(row_id, 24, 80)
            .map_err(|e| WireError::of(&e));
    };
    create_terminal_operation(engine, &owner, ticket, |engine| {
        engine.create_terminal_row_tab(row_id, 24, 80)
    })
}

/// Who owns a live companion terminal, `None` when the id names nothing.
fn terminal_owner_of(engine: &Engine, terminal_id: &str) -> Option<TerminalOwner> {
    engine
        .companion_terminals
        .get(terminal_id)
        .map(|t| t.owner.clone())
}

/// A live companion terminal's owner and the directory it was spawned in.
fn terminal_root(
    engine: &Engine,
    terminal_id: &str,
) -> Option<(TerminalOwner, std::path::PathBuf)> {
    engine
        .companion_terminals
        .get(terminal_id)
        .map(|t| (t.owner.clone(), t.client.spawn_dir().to_path_buf()))
}

/// Create an agent tab, followed by `ticket` when the client follows it.
fn create_agent_tab_request(
    engine: &mut Engine,
    session_id: &str,
    provider: Option<String>,
    ticket: Option<&OperationTicket>,
) -> Result<(String, String), WireError> {
    if let Some(ticket) = ticket {
        engine.open_operation(&ticket.id, ticket.kind);
    }
    let owner = dux_core::model::TerminalOwner::Session(session_id.to_string());
    let res = engine
        .admit(
            ticket.map(|ticket| ticket.id.as_str()),
            &engine.inside_admission(&owner),
        )
        .map_err(|in_the_way| WireError::of(&in_the_way.into()))
        .and_then(|()| create_agent_tab_inner(engine, session_id, provider));
    if let Some(ticket) = ticket {
        match &res {
            // Whether the tab came up is its launch report's to say, so
            // the record holds the tab until that report.
            Ok((tab_id, _)) => {
                engine.operations.hold(
                    &ticket.id,
                    &dux_core::operations::Hold::exclusive(dux_core::engine::InFlightKey::Tab(
                        TabId::new(tab_id.clone()),
                    )),
                );
                engine.operations.note(
                    &ticket.id,
                    &dux_core::operations::OperationNotes {
                        created: vec![tab_id.clone()],
                        ..Default::default()
                    },
                );
                engine.operations.await_key(
                    &ticket.id,
                    &dux_core::operations::launch_binding_key(tab_id),
                );
                ticket.hand_back(engine);
            }
            Err(_) => engine.operations.discard(&ticket.id),
        }
    }
    res
}

/// Start a dormant tab, followed by `ticket` when the client follows it.
fn start_agent_tab_request(
    engine: &mut Engine,
    tab_id: &str,
    ticket: Option<&OperationTicket>,
) -> Result<(), WireError> {
    if let Some(ticket) = ticket {
        engine.open_operation(&ticket.id, ticket.kind);
    }
    // Refused while another change holds the tab or its agent.
    let admitted = match engine.owning_session_for_tab(tab_id) {
        Some(session_id) => engine.admit(
            ticket.map(|ticket| ticket.id.as_str()),
            &engine.tab_admission(&session_id, TabId::new(tab_id.to_string())),
        ),
        None => Ok(()),
    };
    // Already running is success, not a second launch: the card can be
    // pressed from a page whose spine has not caught up yet.
    let running = engine.providers.contains_key(TabIdRef::new(tab_id));
    let res = match admitted {
        Err(in_the_way) => Err(WireError::of(&in_the_way.into())),
        Ok(()) if running => Ok(()),
        Ok(()) => launch_agent(engine, tab_id),
    };
    if let Some(ticket) = ticket {
        match &res {
            // Nothing was started, so this is the end of it.
            Ok(()) if running => {
                engine
                    .operations
                    .finish(&ticket.id, StatusTone::Info, "", None, Instant::now());
                ticket.hand_back(engine);
            }
            // A launch started here or already in flight: its report is the
            // outcome, keyed by the slot tab's stored id whatever the route's spelling.
            Ok(()) => {
                let launched = engine
                    .session_for_slot_tab(TabIdRef::new(tab_id))
                    .map_or_else(
                        || tab_id.to_string(),
                        |session| session.slot_tab_id().to_string(),
                    );
                engine.operations.await_key(
                    &ticket.id,
                    &dux_core::operations::launch_binding_key(&launched),
                );
                ticket.hand_back(engine);
            }
            Err(_) => engine.operations.discard(&ticket.id),
        }
    }
    res
}

/// The id of a session's first tab, `None` when the session is unknown.
fn slot_tab_id(engine: &Engine, session_id: &str) -> Option<String> {
    engine
        .session_by_id(session_id)
        .map(|s| s.slot_tab_id().to_string())
}

/// Which session owns this extra tab. Slot-ness is asked of the resolver, not inferred
/// from storage: only the stored-owner lookup excludes the slot tab, whose owner is resolved.
fn tab_session(engine: &Engine, tab_id: &str) -> Option<String> {
    match engine.session_for_slot_tab(TabIdRef::new(tab_id)) {
        Some(_) => None,
        None => engine
            .agent_tabs
            .get(TabIdRef::new(tab_id))
            .map(|t| t.session_id.clone()),
    }
}

/// The directory an agent works in, `None` when the session is unknown.
fn session_worktree(engine: &Engine, session_id: &str) -> Option<String> {
    engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .map(|s| s.directory().to_string())
}

/// Why an agent's directory is out of reach, if it is: gone, or a folder dux cannot confirm
/// it made. Refreshed off-thread, so this call answers with the previous verdict and the
/// next one sees the new answer.
fn out_of_reach_reason(engine: &mut Engine, session_id: &str) -> Option<dux_core::prose::Prose> {
    engine.spawn_folder_repo_probe(session_id);
    engine.directory_out_of_reach_prose(session_id)
}

/// What git may do in an agent's folder. Refresh first: the probe is off-thread, so
/// this call answers with the previous verdict and the next sees the new one.
fn session_git_access(
    engine: &mut Engine,
    session_id: &str,
) -> Option<dux_core::engine::SessionGitAccess> {
    engine.spawn_folder_repo_probe(session_id);
    engine.session_git_access(session_id)
}

/// A project's path, `None` when the project is unknown.
fn project_path(engine: &Engine, project_id: &str) -> Option<String> {
    engine
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .map(|p| p.path.clone())
}

/// One agent as `GET /api/v1/sessions/:id` reads it.
pub(crate) struct SessionRead {
    pub(crate) session: dux_core::viewmodel::SessionView,
    pub(crate) terminals: Vec<dux_core::viewmodel::TerminalView>,
    /// Its terminals a person closed whose shell has not exited yet.
    pub(crate) closing_terminals: Vec<dux_core::viewmodel::ClosingTerminalView>,
}

/// One session's view with the same input-owner overlay as the spine, plus the
/// terminals it owns, open and closing; `None` for an unknown id.
fn session_with_terminals(
    engine: &Engine,
    input_owners: &PtySizeOwners,
    id: &str,
) -> Option<SessionRead> {
    engine.session_view(id).map(|mut session| {
        let (owners, _) = input_owners.input_owner_records_snapshot();
        overlay_session_input_owners(&mut session, &owners);
        let mut terminals =
            engine.terminal_views_for_owner(dux_core::model::TerminalOwnerRef::Session(id));
        overlay_terminal_input_owners(&mut terminals, &owners);
        let mut closing_terminals: Vec<dux_core::viewmodel::ClosingTerminalView> = engine
            .closing_terminal_views()
            .into_iter()
            .filter(|terminal| {
                matches!(
                    &terminal.owner,
                    dux_core::viewmodel::TerminalOwnerView::Session { session_id } if session_id == id
                )
            })
            .collect();
        overlay_closing_terminal_input_owners(&mut closing_terminals, &owners);
        SessionRead {
            session,
            terminals,
            closing_terminals,
        }
    })
}

/// The next changed-files revision for a session. On a DB error it falls back to 0,
/// which the client treats as a redundant refetch, and logs the error.
fn next_changes_rev(engine: &Engine, session_id: &str) -> u64 {
    engine
        .session_store
        .next_changes_rev(session_id)
        .unwrap_or_else(|e| {
            dux_core::logger::error(&format!(
                "next_changes_rev failed for session {session_id}: {e}"
            ));
            0
        })
}

/// Where the project browser starts.
fn browse_start_dir(engine: &Engine) -> String {
    dux_core::project_browser::resolve_start_dir(&engine.config)
        .to_string_lossy()
        .to_string()
}

/// Everything the pull-request reference resolver needs, cloned off the engine.
fn pull_request_resolution_inputs(engine: &Engine) -> PullRequestResolutionInputs {
    PullRequestResolutionInputs {
        projects: engine.projects.clone(),
        policy: engine.github_host_policy(),
        protocols: engine.github_git_protocols(),
        gh_program: engine.gh_probe.program.clone(),
        github_integration: if engine.github_integration_enabled {
            dux_core::engine::GithubIntegration::Enabled
        } else {
            dux_core::engine::GithubIntegration::Disabled
        },
        gh_status: engine.gh_status,
        worktrees_root: engine.paths.worktrees_root.clone(),
    }
}

/// The inputs to classify a project's managed worktrees, `None` when the
/// project is unknown.
fn project_worktree_inputs(engine: &Engine, project_id: &str) -> Option<ProjectWorktreeInputs> {
    engine
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .cloned()
        .map(|project| ProjectWorktreeInputs {
            project,
            paths: engine.paths.clone(),
            sessions: engine.sessions.clone(),
            projects: engine.projects.clone(),
            busy: engine.busy_folders(),
        })
}

/// Where an agent's startup-command logs live. `None` when the session id is
/// unknown; `Some((paths, None))` for a standalone agent, which has no project and
/// therefore no startup-command log directory.
fn session_startup_log_context(
    engine: &Engine,
    session_id: &str,
) -> Option<(dux_core::config::DuxPaths, Option<String>)> {
    engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .map(|session| {
            (
                engine.paths.clone(),
                session.project_id().map(str::to_string),
            )
        })
}

/// Where a project's startup-command logs live, `None` when it is unknown.
fn project_startup_log_context(
    engine: &Engine,
    project_id: &str,
) -> Option<dux_core::config::DuxPaths> {
    engine
        .projects
        .iter()
        .find(|p| p.id == project_id)
        .map(|_| engine.paths.clone())
}

/// Record `version` as the last one the user has seen.
fn mark_version_seen(engine: &Engine, version: &str) -> Result<(), String> {
    engine
        .session_store
        .set_last_seen_version(version)
        .map_err(|err| format!("{err:#}"))
}

/// Why the raw config editor refused an edit that sets, changes or clears the
/// web password.
// backtick-ok: an HTTP refusal of the raw config editor's save, not a status.
const PASSWORD_EDIT_REFUSAL: &str = "The web password cannot be set, changed or removed \
     from the config editor, so nothing was written. Change it from Preferences, which asks \
     for the current password, or with `dux config set server.auth.password` on the machine \
     dux runs on, and keep password_hash as it is in this edit.";

/// A raw `config.toml` save the config writer thread is writing, with the route's
/// reply: the engine loop answers it once the writer is done.
struct PendingRawSave {
    done: std::sync::mpsc::Receiver<anyhow::Result<()>>,
    reply: oneshot::Sender<Result<(), RawWriteError>>,
    /// How many more reloads must come into force before one has read the
    /// file this save writes; at zero memory holds what the save wrote.
    reloads_before_taken_on: u8,
}

/// Validate a raw `config.toml` edit and queue its write on the config writer
/// thread; the file's own lock is waited for there, never on the engine's loop,
/// which keeps answering terminals meanwhile. Save persists but does not apply:
/// `engine.config` is left alone until a reload.
///
/// Answers the lane the queued write's result comes back on.
fn write_raw_config_on_engine(
    engine: &Engine,
    content: &str,
    token: Option<&str>,
) -> Result<std::sync::mpsc::Receiver<anyhow::Result<()>>, RawWriteError> {
    let Some(token) = token else {
        return Err(RawWriteError::NoToken(
            "This save carries no proof of what it read, so it could undo a change made since. \
             Reopen the config editor and save again."
                .to_string(),
        ));
    };
    write_raw_config_checked(engine, content, token)
}

/// [`write_raw_config_on_engine`] once the save's token is in hand.
fn write_raw_config_checked(
    engine: &Engine,
    content: &str,
    token: &str,
) -> Result<std::sync::mpsc::Receiver<anyhow::Result<()>>, RawWriteError> {
    let refused = RawWriteError::Refused;
    dux_core::config::validate_config_str(content)
        .map_err(|e| refused(format!("config.toml is not valid: {e}")))?;
    // Every guard below judges the file as a start would load it, with the load
    // migrations applied, so a deprecated `[server] bind` cannot change the host.
    let parsed = dux_core::config::effective_config_from_text(content)
        .map_err(|e| refused(format!("config.toml is not valid: {}", e.reason())))?;
    // The web editor leaves the server perimeter alone: `host` needs a restart, while
    // `allowed_hosts` is live and its refusal names the reload.
    if parsed.server.host != engine.config.server.host {
        return Err(refused(
            "Server host cannot be changed from the web editor; edit config.toml directly \
             and restart."
                .to_string(),
        ));
    }
    if parsed.server.allowed_hosts != engine.config.server.allowed_hosts {
        return Err(refused(
            "Server allowed_hosts cannot be changed from the web editor; edit config.toml \
             directly and run Reload config, which applies it to the running server."
                .to_string(),
        ));
    }
    // The write is queued behind every managed save already asked for, so a
    // coalesced one cannot clobber it, and it persists the text verbatim if it
    // leaves the web password as the file has it.
    let path = engine.paths.config_path.clone();
    let text = content.to_string();
    let save_token = token.to_string();
    let running_hash = engine.config.server.auth.password_hash.clone();
    let new_hash = parsed.server.auth.password_hash.clone();
    let Some(done) = engine.config_writer.run_after_pending_saves(move || {
        dux_core::config_write::replace_config_file(&path, |current| {
            // The save carries proof of what it read; a file that moved since
            // (a `dux config set`, a ban, another editor) is not overwritten.
            if dux_core::config_write::read_token(current) != save_token {
                return Err(RawEditStop::Changed.into());
            }
            let current_hash = current
                .and_then(|raw| dux_core::config::auth_section_of(raw).ok())
                .map_or(running_hash, |auth| auth.password_hash);
            if new_hash != current_hash {
                return Err(RawEditStop::PasswordEdit.into());
            }
            Ok((text, ()))
        })?;
        Ok(())
    }) else {
        return Err(RawWriteError::WriterEnded);
    };
    Ok(done)
}

/// What the browser is told about a raw save the config writer thread finished.
/// The absolute config-dir path never reaches it: only the underlying error is
/// returned.
fn raw_write_error(failure: &anyhow::Error) -> RawWriteError {
    match failure
        .chain()
        .find_map(|cause| cause.downcast_ref::<RawEditStop>())
    {
        Some(stop @ RawEditStop::Changed) => RawWriteError::Changed(stop.to_string()),
        Some(stop @ RawEditStop::PasswordEdit) => RawWriteError::Refused(stop.to_string()),
        None if failure
            .downcast_ref::<dux_core::config_write::ConfigLockHeld>()
            .is_some() =>
        {
            RawWriteError::InTheWay
        }
        None => RawWriteError::NotWritten(failure.root_cause().to_string()),
    }
}

/// Why a PTY subscribe onto a tab whose last run failed is refused. The socket's close
/// carries a fixed code, so this sentence reaches the user as a keyed toast instead.
fn last_run_failed_refusal() -> String {
    "This tab's last run failed, so it will not be started by opening it. \
     Start it explicitly to try again."
        .to_string()
}

/// Whether the pane behind a terminal socket is on screen. A part of a stack
/// kept mounted off screen is not looking at its tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PaneVisibility {
    OnScreen,
    OffScreen,
}

/// What a `SubscribePty` asks for: the tab, and whether the pane opening it
/// is on screen.
struct Subscribe {
    tab_id: String,
    viewed: PaneVisibility,
}

/// Which pull-request check looking at a tab started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LookedAtCheck {
    /// The tight foreground refresh, for a genuine change of focus.
    Foreground,
    /// The normal background cadence, for the agent already in focus.
    Cadence,
}

/// A tab is being looked at. Answers the pull-request check it started, or `None` for a
/// non-agent id; the attention flag is cleared on the tab id, so a stale id leaks nothing.
fn note_tab_looked_at(
    engine: &mut Engine,
    last_pr_foregrounded: &mut Option<String>,
    tab_id: &str,
) -> Option<LookedAtCheck> {
    let owner = engine.owning_session_for_tab(tab_id)?;
    let check = if last_pr_foregrounded.as_deref() == Some(owner.as_str()) {
        engine.spawn_pr_check_for_session(&owner, dux_core::engine::PR_CHECK_MIN_INTERVAL);
        LookedAtCheck::Cadence
    } else {
        engine.spawn_foreground_pr_check(&owner);
        LookedAtCheck::Foreground
    };
    *last_pr_foregrounded = Some(owner);
    engine.note_agent_viewed_if_known(tab_id);
    Some(check)
}

/// Handle a `SubscribePty` request: reply immediately when the provider exists,
/// otherwise launch or resume it and defer the reply via a `PendingSubscribe`.
fn handle_subscribe(
    engine: &mut Engine,
    pending: &mut Vec<PendingSubscribe>,
    last_pr_foregrounded: &mut Option<String>,
    status_tx: &mut StatusEmitter,
    Subscribe { tab_id, viewed }: Subscribe,
    reply: oneshot::Sender<Result<PtySubscription, String>>,
) {
    // A pane mounted off screen is not looking at its tab: it must neither clear its
    // attention nor start a foreground check. Coming on screen is `PtyShown`.
    if viewed == PaneVisibility::OnScreen {
        note_tab_looked_at(engine, last_pr_foregrounded, &tab_id);
    }
    if let Some(client) = engine.providers.get(TabIdRef::new(&tab_id)) {
        let _ = reply.send(Ok(client.subscribe_with_repaint()));
        return;
    }
    // Subscribing force-launches a dormant tab deliberately, but must not start one whose
    // last run failed or one a recreate is restarting: either would relaunch on every attach.
    // The refusal has a key apart from the tab's launches: the browser reads a
    // warning under `tab-launch-` as a launch that failed and took its tab away.
    if engine.tab_last_run_failed(&tab_id) {
        let _ = status_tx.send(
            WireStatus::new("warning", last_run_failed_refusal())
                .with_key(format!("tab-open-{tab_id}")),
        );
        let _ = reply.send(Err(last_run_failed_refusal()));
        return;
    }
    // Nor a tab a working-copy recreate is about to start again: its old process is
    // still shutting down, and the restart starts it once that has gone.
    if let Some(refusal) = engine.restart_launch_refusal(TabIdRef::new(&tab_id)) {
        let _ = reply.send(Err(refusal.to_string()));
        let _ = status_tx
            .send(WireStatus::new("info", refusal).with_key(format!("tab-launch-{tab_id}")));
        return;
    }
    // Nor a tab another change holds, directly or through its agent, so an open pane
    // cannot undo a stop in flight; joining a running launch starts nothing.
    let launching = engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
        tab_id.clone(),
    )));
    if !launching
        && let Some(session_id) = engine.owning_session_for_tab(&tab_id)
        && let Err(in_the_way) =
            engine.check_admission(&engine.tab_admission(&session_id, TabId::new(tab_id.clone())))
    {
        let _ = reply.send(Err(in_the_way.to_string()));
        return;
    }
    match launch_agent(engine, &tab_id) {
        Ok(()) => pending.push(PendingSubscribe {
            tab_id: TabId::new(tab_id),
            reply: Some(reply),
            deadline: Instant::now() + LAUNCH_TIMEOUT,
        }),
        Err(e) => {
            let _ = reply.send(Err(e.message));
        }
    }
}

/// Create a terminal through `create`, followed as an operation when a client
/// asked: the record opens before the call and ends with it (a terminal raises no status).
fn create_terminal_operation(
    engine: &mut Engine,
    owner: &dux_core::model::TerminalOwner,
    ticket: Option<&OperationTicket>,
    create: impl FnOnce(&mut Engine) -> anyhow::Result<(String, String)>,
) -> Result<(String, String), WireError> {
    if let Some(ticket) = ticket {
        engine.open_operation(&ticket.id, ticket.kind);
    }
    // Refused while another change holds the agent or project it opens in.
    let admitted = engine.admit(
        ticket.map(|ticket| ticket.id.as_str()),
        &engine.inside_admission(owner),
    );
    let res = admitted
        .map_err(|in_the_way| WireError::of(&in_the_way.into()))
        .and_then(|()| create(engine).map_err(|e| WireError::of(&e)));
    if let Some(ticket) = ticket {
        match &res {
            Ok((terminal_id, _)) => {
                engine.operations.note(
                    &ticket.id,
                    &dux_core::operations::OperationNotes {
                        created: vec![terminal_id.clone()],
                        ..Default::default()
                    },
                );
                engine
                    .operations
                    .finish(&ticket.id, StatusTone::Info, "", None, Instant::now());
                ticket.hand_back(engine);
            }
            Err(_) => engine.operations.discard(&ticket.id),
        }
    }
    res
}

/// Resolve `provider` (or the session's project default) and create a tab, replying
/// `(tab_id, provider)`; the launch is dispatched fire-and-forget inside `create_tab`.
fn create_agent_tab_inner(
    engine: &mut Engine,
    session_id: &str,
    provider: Option<String>,
) -> Result<(String, String), WireError> {
    let session = engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .cloned()
        .ok_or_else(|| {
            unknown(
                dux_core::answer::Subject::Session,
                format!("unknown session {session_id}"),
            )
        })?;
    let provider = match provider {
        Some(p) => {
            if !engine.config.providers.commands.contains_key(&p) {
                return Err(WireError::of(
                    &dux_core::answer::Refused::prose(dux_core::provider::provider_not_configured(
                        &p,
                    ))
                    .into(),
                ));
            }
            dux_core::model::ProviderKind::new(p)
        }
        // The single-source new-tab default: the owning project's provider, else the
        // global config default.
        None => engine.default_provider_for_new_tab(session.project_id()),
    };
    let provider_str = provider.as_str().to_string();
    let tab_id = engine
        .create_tab(session_id, provider, (24, 80))
        .map_err(|e| WireError::of(&e))?;
    Ok((tab_id, provider_str))
}

/// The refusal of a request naming a `subject` the engine does not know, said in `message`.
fn unknown(subject: dux_core::answer::Subject, message: String) -> WireError {
    WireError::of(&dux_core::answer::Refused::unknown(subject, message).into())
}

/// Launch or resume the provider for a subscribed id, a session's slot tab or one of its
/// extra tabs. The provider arrives later through the worker-event drain.
fn launch_agent(engine: &mut Engine, subscribed_id: &str) -> Result<(), WireError> {
    // A launch is already running for this id: just wait for it. The guard keys by the
    // subscribed id, matching the tab-keyed in-flight lock.
    let subscribed_tab = TabIdRef::new(subscribed_id);
    if engine.is_in_flight(&InFlightKey::AgentLaunch(subscribed_tab.to_owned())) {
        return Ok(());
    }
    // Session-slot tab: the id names an agent's first tab, worded by the start it makes,
    // as the TUI's reconnect is.
    if let Some(session) = engine.session_for_slot_tab(subscribed_tab).cloned() {
        let request = engine.agent_start_launch_request(session, (24, 80));
        return dispatch_launch(engine, request);
    }
    // Extra tab: resolve the owning session and the tab's provider. Resume is
    // per-provider, and a tab-aware message avoids naming the wrong provider.
    let tab = engine
        .agent_tabs
        .get(subscribed_tab)
        .cloned()
        .ok_or_else(|| {
            unknown(
                dux_core::answer::Subject::Tab,
                format!("unknown tab {subscribed_id}"),
            )
        })?;
    // Refuse to launch an extra tab into a session that is mid-deletion, whose worktree
    // is about to be removed, so a fresh provider cannot race `git::remove_worktree`.
    if engine.closing_sessions.contains(&tab.session_id) {
        return Err(format!(
            "session {} is being deleted; not launching its tab",
            tab.session_id
        )
        .into());
    }
    // Resolution, the per-provider resume decision, the wording and the request build
    // are the single-source `dormant_tab_launch_request`; the tab is known here, so
    // `None` is the agent it belongs to that is not there.
    let request = engine
        .dormant_tab_launch_request(subscribed_id, (24, 80))
        .ok_or_else(|| {
            unknown(
                dux_core::answer::Subject::Session,
                format!("unknown session {}", tab.session_id),
            )
        })?;
    dispatch_launch(engine, request)
}

/// Run a built launch request through the dispatch chokepoint and turn a refusal into an
/// `Err`: the chokepoint answers `Ok(view { launched: false })`, not an `Err`.
fn dispatch_launch(engine: &mut Engine, request: AgentLaunchRequest) -> Result<(), WireError> {
    let reaction = engine
        .apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .map_err(|e| WireError::of(&e))?;
    if let EventReaction::DispatchAgentLaunchView(view) = &reaction
        && !view.launched
    {
        let message = view.status.as_ref().map_or_else(
            || "Agent launch was refused.".to_string(),
            |s| s.message.clone(),
        );
        if view.failed {
            return Err(WireError::failed(message));
        }
        return Err(message.into());
    }
    Ok(())
}

/// The startup log line announcing the auto-reopen sweep, counting the agents
/// it is about to relaunch.
fn auto_reopen_log_line(count: usize) -> String {
    let verb = if count == 1 { "was" } else { "were" };
    format!(
        "Auto-reopening {} that {verb} running when dux last exited...",
        dux_core::text::count_of(count, "tab")
    )
}

#[cfg(test)]
mod tests {
    /// A raw editor save as the editor makes it: read the file for its token, then
    /// save over what was read.
    async fn save_raw(
        handle: &super::EngineHandle,
        content: impl Into<String>,
    ) -> Result<(), super::RawWriteError> {
        let token = handle.read_raw_config().await.expect("read").token;
        handle.write_raw_config(content.into(), Some(token)).await
    }

    use super::*;
    // The test flavour: stock provider names, harmless commands.
    use crate::test_support::bootstrap_test_engine as bootstrap_engine;
    use dux_core::config::{DuxPaths, server_restart_settings_changed};
    use dux_core::statusline::FINAL_REPLAY_WINDOW;

    /// A declined change's warning or error, meant for the connection that
    /// asked, is the one its route answers with, so that connection's stream is
    /// not told it again; a busy, a change that was made, and another
    /// connection's status are shown as they are.
    #[test]
    fn the_asker_hears_a_declined_change_once() {
        let outcome = |tone: &str, not_made: Option<dux_core::wire::NotMade>| {
            let mut status = WireStatus::new(tone, "dux is already pulling.");
            status.scope = StatusScope::Connection("c1".to_string());
            WireCommandOutcome {
                status: Some(status),
                not_made,
                ..WireCommandOutcome::default()
            }
        };
        let in_the_way = Some(dux_core::wire::NotMade::InTheWay);
        for tone in ["warning", "error"] {
            assert!(
                answered_to_asker(&outcome(tone, in_the_way.clone()), Some("c1")).is_some(),
                "{tone}"
            );
            assert!(answered_to_asker(&outcome(tone, in_the_way.clone()), Some("c2")).is_none());
            assert!(answered_to_asker(&outcome(tone, None), Some("c1")).is_none());
        }
        assert!(answered_to_asker(&outcome("busy", in_the_way), Some("c1")).is_none());
    }

    /// An engine whose project `p1` (named `p1`) is in the database and in
    /// memory, its startup command already set to `make setup` in memory, as
    /// a saved change leaves it before the completion is mirrored.
    fn engine_with_a_saved_startup_command(paths: &DuxPaths) -> Engine {
        dux_core::storage::SessionStore::open(&paths.sessions_db_path)
            .unwrap()
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: paths.root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .unwrap();
        let mut engine = bootstrap_engine(paths).expect("engine");
        engine.projects[0].startup_command = Some("make setup".to_string());
        engine
    }

    fn startup_command_saved(status_op_id: &str, view: ProjectPersistenceView) -> EventReaction {
        EventReaction::ProjectPersistenceOutcome(Box::new(
            dux_core::engine::ProjectPersistenceOutcome {
                action: dux_core::worker::ProjectPersistenceAction::UpdateStartupCommand {
                    project_id: "p1".to_string(),
                    project_name: "p1".to_string(),
                    startup_command: Some("make setup".to_string()),
                },
                view,
                status_op_id: Some(status_op_id.to_string()),
            },
        ))
    }

    fn startup_command_updated() -> ProjectPersistenceView {
        ProjectPersistenceView::StartupCommandUpdated {
            project_name: "p1".to_string(),
            startup_command: Some("make setup".to_string()),
        }
    }

    fn config_names_the_command(paths: &DuxPaths) -> bool {
        std::fs::read_to_string(&paths.config_path)
            .unwrap_or_default()
            .contains("make setup")
    }

    /// A web server started after dux said a provider is missing (the terminal
    /// UI's background server, which starts once the terminal UI has drained
    /// the warning) still has it waiting for the first browser to open.
    #[test]
    fn a_server_started_after_the_missing_provider_warning_holds_it_for_the_first_page() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[defaults]\nprovider = \"ghost\"\n").unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        while engine.worker_rx.try_recv().is_ok() {}
        let (_handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        // Long after the start, past the window a joining page is handed it in.
        svc.status
            .tick(Instant::now() + dux_core::statusline::FINAL_REPLAY_WINDOW);

        let late = svc.status.take_late_finals();
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(
            late[0].key.as_deref(),
            Some(dux_core::engine::MISSING_PROVIDERS_STATUS_KEY)
        );
        assert!(late[0].message.contains("ghost"), "{late:?}");
    }

    /// One-time messages said while no browser was connected, two at once,
    /// reach the first page that opens after their replay window, and only then
    /// are they said; one said while a page is open is said at once.
    #[test]
    fn one_time_messages_wait_for_a_page_and_are_said_once_one_has_them() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        while engine.worker_rx.try_recv().is_ok() {}
        let (handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let drain = |engine: &mut Engine, svc: &mut EngineService| {
            while let Ok(event) = engine.worker_rx.try_recv() {
                let reaction = engine.process_worker_event(event);
                svc.fanout_reaction(engine, &reaction, FollowupRouting::RunEverything);
            }
        };
        engine.say_once_for_tests("first", "The first thing to know.".into());
        engine.say_once_for_tests("second", "The second thing to know.".into());
        drain(&mut engine, &mut svc);
        assert!(
            !engine.said_for_tests("first") && !engine.said_for_tests("second"),
            "nobody was connected"
        );

        svc.status
            .tick(Instant::now() + dux_core::statusline::FINAL_REPLAY_WINDOW);
        let late: Vec<String> = svc
            .status
            .take_late_finals_with_notices(&mut engine)
            .into_iter()
            .map(|status| status.message)
            .collect();
        assert_eq!(
            late,
            vec![
                "The first thing to know.".to_string(),
                "The second thing to know.".to_string()
            ]
        );
        assert!(engine.said_for_tests("first") && engine.said_for_tests("second"));
        assert_eq!(
            svc.status.take_late_finals_with_notices(&mut engine),
            Vec::<KeyedWireStatus>::new()
        );

        handle
            .events_watchers()
            .store(1, std::sync::atomic::Ordering::Relaxed);
        engine.say_once_for_tests("third", "The third thing to know.".into());
        drain(&mut engine, &mut svc);
        assert!(engine.said_for_tests("third"));
    }

    /// While the terminal UI drains, a project save it asked for is its own to
    /// mirror into config.toml: this layer writes nothing for it, so the file
    /// is written once. With nothing else draining, this layer mirrors it.
    #[test]
    fn a_project_save_the_terminal_ui_asked_for_is_not_mirrored_by_origin() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_a_saved_startup_command(&paths);
        let (_handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let reaction = startup_command_saved("a-tui-op", startup_command_updated());

        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);
        assert!(!config_names_the_command(&paths));

        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::RunEverything);
        assert!(config_names_the_command(&paths));
    }

    /// A browser's project save is this layer's alone while the terminal UI
    /// drains: mirrored into config.toml, answered, and no longer routed to
    /// the web once answered.
    #[test]
    fn a_browsers_project_save_is_mirrored_and_answered_by_origin() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_a_saved_startup_command(&paths);
        let (_handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        engine
            .pending_web_project_saves
            .insert("a-web-save".to_string());
        let (reply, mut answer) = oneshot::channel();
        svc.pending_project_saves
            .insert("a-web-save".to_string(), PendingProjectSave { reply });

        svc.fanout_reaction(
            &mut engine,
            &startup_command_saved("a-web-save", startup_command_updated()),
            FollowupRouting::ByOrigin,
        );

        assert_eq!(answer.try_recv().expect("answered"), Ok(()));
        assert!(config_names_the_command(&paths));
        assert!(engine.pending_web_project_saves.is_empty());
    }

    /// A failed save whose browser hung up goes to the people on screen, the
    /// project's name a chip rather than a quotation.
    #[test]
    fn a_failed_project_save_nobody_waits_for_names_the_project_as_a_chip() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_a_saved_startup_command(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        engine
            .pending_web_project_saves
            .insert("a-web-save".to_string());
        let (reply, answer) = oneshot::channel();
        drop(answer);
        svc.pending_project_saves
            .insert("a-web-save".to_string(), PendingProjectSave { reply });

        svc.fanout_reaction(
            &mut engine,
            &startup_command_saved(
                "a-web-save",
                ProjectPersistenceView::PersistenceFailed {
                    error: "disk full".to_string(),
                },
            ),
            FollowupRouting::ByOrigin,
        );

        let status = statuses.try_recv().expect("broadcast");
        assert_eq!(
            status.message,
            "The startup command for project \"p1\" was not saved: the session database \
             could not be written: disk full"
        );
        assert!(
            status
                .segments
                .unwrap_or_default()
                .contains(&dux_core::prose::ProseSegment::Name {
                    name: "p1".to_string(),
                    quoted: true,
                }),
            "the project is a chip"
        );
    }

    /// A save the engine took and stopped answering about is neither saved
    /// nor not saved: it is the third outcome.
    #[tokio::test]
    async fn a_project_save_the_engine_never_answers_is_told_apart() {
        let (tmp, paths) = temp_paths();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let handle = passing_through(handle, |_| Pass::Drop);

        let answer = handle
            .save_project_setting(
                WireCommand::UpdateProjectStartupCommand {
                    project_id: "p1".to_string(),
                    startup_command: None,
                },
                StatusScope::All,
            )
            .await;

        assert_eq!(answer, Err(ProjectSaveFailure::NoAnswer));
    }

    /// A save that never reached the engine was not made.
    #[tokio::test]
    async fn a_project_save_the_engine_never_took_was_not_made() {
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        drop(ends);

        let answer = handle
            .save_project_setting(
                WireCommand::UpdateProjectStartupCommand {
                    project_id: "p1".to_string(),
                    startup_command: None,
                },
                StatusScope::All,
            )
            .await;

        assert_eq!(answer, Err(ProjectSaveFailure::NotSent));
    }

    /// A named pipe at `path`, made by `mkfifo(1)` because rustix has no
    /// `mkfifoat` on macOS.
    fn make_pipe(path: &std::path::Path) {
        let made = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("spawn mkfifo");
        assert!(made.success(), "mkfifo {} failed", path.display());
    }

    fn temp_paths() -> (dux_core::test_scratch::ScratchDir, DuxPaths) {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let root = tmp.path().to_path_buf();
        let paths = crate::test_support::test_paths(&root);
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        (tmp, paths)
    }

    /// A command-line change the core's first turn applies still hands its status to the
    /// terminal UI: a request waiting in the socket backlog during a hand-over is exactly that.
    #[test]
    fn a_change_applied_on_the_first_turn_reaches_the_terminal_ui() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine
            .sessions
            .push(crate::test_support::sample_agent("s-cli"));
        let (handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let client = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("a runtime")
                .block_on(handle.apply_wire(WireCommand::DeleteSession {
                    branches: None,
                    session_id: "s-cli".to_string(),
                    delete_worktree: false,
                    delete_branch: None,
                    delete_folder: None,
                }))
        });
        let deadline = Instant::now() + std::time::Duration::from_secs(15);
        while svc.req_rx.is_empty() {
            assert!(
                Instant::now() < deadline,
                "the delete never reached the engine"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let outcome = svc.service_engine_once(&mut engine);

        client
            .join()
            .expect("the client thread")
            .expect("the delete is applied");
        assert!(
            outcome
                .statuses
                .iter()
                .any(|status| status.message.contains("Deleted")),
            "{:?}",
            outcome.statuses
        );
    }

    /// The pre-consume seam announces a reload the drainer has not applied yet, so it
    /// must not move the caps the routes answer on: an apply that fails would leave every
    /// route running the incoming limits against the old config.
    #[test]
    fn announcing_a_reload_leaves_the_live_limits_where_they_were() {
        let (_tmp, paths) = temp_paths();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let limits = handle.live_limits();
        limits.set_search_index_max_files(9);
        limits.set_access_log(crate::server::AccessLog::Off);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        let mut config = engine.config.clone();
        config.server.search_index_max_files = 4321;
        config.server.access_log = true;
        svc.announce_config_reload(
            &engine,
            &EventReaction::ApplyReloadedConfig(Box::new(config)),
        );

        assert_eq!(limits.search_index_max_files(), 9);
        assert!(!limits.access_log());
    }

    /// A config change the terminal UI's background server picks up is announced
    /// in the background server's words, not in `dux server`'s.
    #[test]
    fn a_change_picked_up_by_the_background_server_is_announced_its_way() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        // A bind-time setting, the one whose restart sentence names the surface,
        // and one a background serve never draws: it must name the first and
        // say nothing about the second.
        let port = engine.config.server.port.wrapping_add(1);
        let qr_codes = !engine.config.server.qr_codes;
        std::fs::write(
            &paths.config_path,
            format!("[server]\nport = {port}\nqr_codes = {qr_codes}\n"),
        )
        .expect("write the changed file");

        let (_handle, ends) = build_actor_channels(&engine);
        let mut svc = crate::background::background_service(&engine, ends);
        let snapshot = svc.status.snapshot_tx.subscribe();
        svc.adopt_disk_config(&mut engine)
            .expect("the changed file is taken on");

        let snap = snapshot.borrow().clone();
        let warning = snap
            .iter()
            .find(|status| status.tone == "warning")
            .unwrap_or_else(|| panic!("a restart warning: {snap:?}"));
        assert!(
            warning.message.contains(
                "With the background server, stopping and starting it again is the restart."
            ),
            "the background server must announce it in its own words: {}",
            warning.message
        );
        assert!(
            !warning.message.contains("qr_codes"),
            "a background serve draws no QR codes: {}",
            warning.message
        );
    }

    /// A config the engine adopted after its own apply failed is in force, so
    /// what a reload owes the running server follows it: the live limits and
    /// the Host guard's allowed hosts take it, and browsers are told to
    /// refetch, rather than everything staying on the config it replaced.
    #[test]
    fn a_config_adopted_after_a_failed_apply_reaches_the_running_server() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let limits = handle.live_limits();
        let mut reloads = handle.subscribe_config_reloads();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let mut before = engine.config.clone();
        engine.config.server.allowed_hosts = vec!["after.example.com".to_string()];
        engine.config.server.search_index_max_files = 4321;
        // The adopted config turns the GitHub integration off: pull-request
        // sync stops, as the terminal UI's reload does.
        before.ui.github_integration = true;
        engine.config.ui.github_integration = false;
        engine.github_integration_enabled = false;
        engine.agent_prs.insert(
            "s1".to_string(),
            vec![dux_core::model::AgentPr::found(
                &dux_core::model::PrInfo {
                    number: 1,
                    state: dux_core::model::PrState::Open,
                    title: "x".into(),
                    host: "github.com".into(),
                    owner_repo: "o/r".into(),
                    url: "https://example".into(),
                    ..Default::default()
                },
                chrono::Utc::now(),
            )],
        );

        let mut statuses = handle.subscribe_status();
        // A client that asked for this reload waits on its record.
        engine.open_operation(
            "reload-op",
            dux_core::operations::OperationKind::ConfigReload,
        );
        engine
            .operations
            .await_reload("reload-op", dux_core::engine::ReloadSlot::Now);
        engine.operations.reload_closed();
        // The adopted config also changes the Tailscale mode, which the serve
        // refuses (it was started with --no-tailscale): the reload is not over
        // until the serve has answered, and then says so.
        engine.config.server.tailscale = "yes".to_string();
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let (control, mut requests) = crate::serve_legs::TailscaleModeControl::new(
            runtime.handle().clone(),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        runtime.spawn(async move {
            if let Some(request) = requests.recv().await {
                let _ = request
                    .reply
                    .send(dux_core::config::TailscaleModeOutcome::RefusedForcedNo);
            }
        });
        let _ = svc.tailscale_mode_control.set(control);
        svc.apply_reload_followup(
            &mut engine,
            EventReaction::ConfigAdopted {
                github_was_enabled: before.ui.github_integration,
                before: Box::new(before),
                error: "the session database could not be read".to_string(),
            },
        );
        let record_now = |engine: &Engine| {
            engine
                .operations
                .peek("reload-op", Instant::now())
                .expect("the record is kept")
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while record_now(&engine).state == dux_core::operations::OperationState::Running
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        let record = record_now(&engine);
        assert_eq!(record.state, dux_core::operations::OperationState::Partial);
        assert!(
            record
                .message
                .contains("the session database could not be read"),
            "{}",
            record.message
        );
        assert!(
            record.message.contains("--no-tailscale"),
            "the refused listener change is named: {}",
            record.message
        );
        let said = std::iter::from_fn(|| statuses.try_recv().ok())
            .find(|status| {
                status.key.as_deref() == Some(dux_core::wire::status_keys::CONFIG_RELOAD)
            })
            .expect("the reload's outcome is said");
        assert!(said.message.contains("in force"), "{}", said.message);
        assert!(engine.agent_prs.is_empty(), "pull-request sync stopped");

        assert_eq!(
            limits.allowed_hosts().snapshot(),
            vec!["after.example.com".to_string()]
        );
        assert_eq!(limits.search_index_max_files(), 4321);
        assert!(reloads.try_recv().is_ok(), "browsers are told to refetch");
    }

    /// In background mode the terminal UI drains, and this seam announces a
    /// reload to browsers: a config the engine adopted after its own apply
    /// failed is announced like one that applied, so browsers refetch and
    /// hear a change only a restart applies.
    #[test]
    fn an_adopted_config_is_announced_to_browsers() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut reloads = handle.subscribe_config_reloads();
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let before = engine.config.clone();
        engine.config.server.port += 1;

        svc.announce_config_reload(
            &engine,
            &EventReaction::ConfigAdopted {
                github_was_enabled: before.ui.github_integration,
                before: Box::new(before),
                error: "the session database could not be read".to_string(),
            },
        );

        assert!(reloads.try_recv().is_ok(), "browsers are told to refetch");
        assert!(
            std::iter::from_fn(|| statuses.try_recv().ok()).any(|status| status.tone == "warning"),
            "the restart warning reaches browsers"
        );
    }

    /// A background worker that died and came back is a fact about the process,
    /// so a web-side producer puts it on the worker lane the terminal UI drains
    /// too, rather than on the browser-only status broadcast.
    #[test]
    fn a_web_side_producer_can_post_onto_the_lane_both_surfaces_drain() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        handle.post_status(dux_core::poller_status::restarted(
            dux_core::poller_status::CHANGED_FILES_LABEL,
            dux_core::poller_status::CHANGED_FILES_FEATURE,
        ));
        assert!(
            statuses.try_recv().is_err(),
            "nothing goes straight onto the browsers' own channel"
        );

        svc.drain_requests(&mut engine);
        let posted = engine.worker_rx.try_recv().expect("a status on the lane");
        let dux_core::worker::WorkerEvent::PollerStatus(status) = posted else {
            panic!("the restart rides the poller-status lane");
        };
        assert_eq!(
            status.key,
            Some(dux_core::poller_status::key(
                dux_core::poller_status::CHANGED_FILES_LABEL
            ))
        );
    }

    /// The announced sentence is keyed on the reload's own key, which is what
    /// lets the drainer's apply outcome REPLACE it in the browser rather than
    /// stack beside it.
    ///
    /// Asserted on the status snapshot, which is what a connecting or
    /// reconnecting tab is replayed: two entries there would be two toasts, one
    /// of them saying browsers are refreshing for a reload that failed.
    #[test]
    fn announcing_a_reload_keys_it_so_the_apply_outcome_replaces_it() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut reloads = handle.subscribe_config_reloads();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        svc.announce_config_reload(
            &engine,
            &EventReaction::ApplyReloadedConfig(Box::new(engine.config.clone())),
        );

        let announced = statuses.try_recv().expect("the announce is emitted");
        assert_eq!(
            announced.key.as_deref(),
            Some(dux_core::wire::status_keys::CONFIG_RELOAD)
        );
        assert_eq!(
            announced.message,
            dux_core::config_reload_status::REFRESHING
        );
        let replayed = handle.status_snapshot();
        assert_eq!(
            replayed
                .iter()
                .filter(|status| status.key.as_deref()
                    == Some(dux_core::wire::status_keys::CONFIG_RELOAD))
                .count(),
            1,
            "the announce is what a joining tab reads until the apply answers"
        );

        // The apply fails, exactly as the engine loop reports it.
        let _ = svc.status.send(WireStatus::from_update(
            &dux_core::config_reload_status::adopted_but_apply_failed("boom"),
        ));

        let replayed: Vec<_> = handle
            .status_snapshot()
            .into_iter()
            .filter(|status| {
                status.key.as_deref() == Some(dux_core::wire::status_keys::CONFIG_RELOAD)
            })
            .collect();
        assert_eq!(replayed.len(), 1, "one key holds one status: {replayed:?}");
        assert_eq!(
            replayed[0].message,
            dux_core::config_reload_status::adopted_but_apply_failed("boom").message,
            "and it is the outcome, not the announcement it answered"
        );
        assert_eq!(replayed[0].tone, "error");

        // A reload dux asked for after its own write announces nothing, and
        // browsers still refetch.
        while statuses.try_recv().is_ok() {}
        while reloads.try_recv().is_ok() {}
        // A real file: an empty one is refused rather than reloaded (see the
        // test below), and swapped in whole as dux's own writes are.
        let staged = paths.config_path.with_extension("staged");
        std::fs::write(&staged, "[ui]\nleft_width_pct = 30\n").unwrap();
        std::fs::rename(&staged, &paths.config_path).unwrap();
        engine
            .reload_after_own_config_write(|engine| {
                engine.apply(dux_core::engine::Command::ReloadConfig)
            })
            .expect("the reload starts");
        let read = loop {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the reload ends");
            if matches!(event, dux_core::worker::WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let reaction = engine.process_worker_event(read);
        svc.announce_config_reload(&engine, &reaction);
        assert!(statuses.try_recv().is_err(), "nothing is announced");
        assert!(reloads.try_recv().is_ok(), "browsers refetch");
    }

    /// A reload dux asked for after its own write that finds the file empty
    /// (an editor truncated it before writing) is refused, not read as the
    /// defaults: nothing is applied and browsers are not told to refetch.
    #[test]
    fn a_reload_after_an_own_write_that_finds_the_file_empty_is_refused() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 30\n").unwrap();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut reloads = handle.subscribe_config_reloads();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let before = engine.config.ui.left_width_pct;

        std::fs::write(&paths.config_path, "\n").unwrap();
        engine
            .reload_after_own_config_write(|engine| {
                engine.apply(dux_core::engine::Command::ReloadConfig)
            })
            .expect("the reload starts");
        let read = loop {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the reload ends");
            if matches!(event, dux_core::worker::WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let reaction = engine.process_worker_event(read);
        let dux_core::engine::EventReaction::OpenConfigReloadFailedModal(message) = &reaction
        else {
            panic!("the refusal is reported as a failed reload");
        };
        assert!(message.contains("is empty"), "{message}");
        svc.announce_config_reload(&engine, &reaction);
        assert!(
            reloads.try_recv().is_err(),
            "browsers are not sent to refetch"
        );
        assert_eq!(engine.config.ui.left_width_pct, before);
    }

    /// And the post-apply half is what moves them, with the section the drainer
    /// adopted.
    #[test]
    fn noting_an_applied_config_moves_the_live_limits() {
        let (_tmp, paths) = temp_paths();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let limits = handle.live_limits();
        limits.set_search_index_max_files(9);
        limits.set_access_log(crate::server::AccessLog::Off);
        let svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        let mut config = engine.config.clone();
        config.server.search_index_max_files = 4321;
        config.server.access_log = true;
        svc.note_config_applied(&config);

        assert_eq!(limits.search_index_max_files(), 4321);
        assert!(limits.access_log());
    }

    /// A change made by the OTHER surface reaches a browser inside one spine-check
    /// period, and it is the mutation bump that carries it.
    ///
    /// The terminal UI applies commands straight to the engine, over channels this
    /// crate never observes, so the request drain's own `request_mutates_spine`
    /// answers cannot see them. Without the bump the change waits for the slow
    /// self-healing backstop, which at the TUI's stretched cadence is seconds. Both
    /// halves are asserted here, because "the bump helps" is only interesting next
    /// to "without it, nothing happens".
    #[test]
    fn an_engine_change_the_web_cannot_see_needs_the_mutation_bump_to_reach_clients() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut spine_changes = handle.subscribe_spine_changes();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        // Stand in for the terminal UI mutating shared state behind the web
        // layer's back: no request was drained, so nothing here knows.
        engine.sessions.push(sample_session(
            "from-the-terminal",
            "project-1",
            "a-new-agent",
            "/tmp/a-new-agent",
        ));

        // One whole check period with no bump: the gate stays shut.
        for _ in 0..SPINE_CHECK_TICK_INTERVAL {
            svc.check_spine(&engine);
        }
        assert!(
            spine_changes.try_recv().is_err(),
            "without the bump the web layer has no signal, so nothing is emitted yet"
        );

        // The bump is what the terminal UI's apply count buys.
        svc.note_mutation();
        for _ in 0..SPINE_CHECK_TICK_INTERVAL {
            svc.check_spine(&engine);
        }
        assert!(
            spine_changes.try_recv().is_ok(),
            "the bump must carry a terminal-side change to clients within one check period"
        );
        drop(handle);
    }

    /// The status contract in concurrent mode.
    ///
    /// A worker-completing final reaches browsers, because it rides the drain
    /// seam. A status the terminal UI sets by hand does not, because it never
    /// becomes a reaction the drain sees, so it never reaches this fanout at all.
    /// Only the first half can regress silently (a fanout that stopped emitting
    /// looks like nothing happening), so that is the half asserted; the second is
    /// asserted negatively, by fanning out a reaction that carries no status and
    /// checking the channel stays quiet.
    ///
    /// Web-originated statuses are a third thing entirely and are unaffected here:
    /// they are scoped per connection inside `handle_request`, before any of this.
    /// The GitHub facts a browser holds in its bootstrap document moving
    /// without an availability transition (a probe moving the hosts, the
    /// terminal UI switching the integration) has browsers refetch it, nested
    /// in a `Multi` or not, and an unrelated reaction does not.
    #[test]
    fn moved_github_facts_have_browsers_refetch_the_bootstrap_document() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut reloads = handle.subscribe_config_reloads();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        svc.fanout_reaction(
            &mut engine,
            &EventReaction::RebuildLeftItems,
            FollowupRouting::ByOrigin,
        );
        assert!(reloads.try_recv().is_err(), "nothing moved");

        for reaction in [
            EventReaction::GithubFactsChanged,
            EventReaction::Multi(vec![
                EventReaction::RebuildLeftItems,
                EventReaction::GithubFactsChanged,
            ]),
        ] {
            svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);
            assert!(reloads.try_recv().is_ok(), "{reaction:?}");
        }
    }

    /// A setting the terminal UI changed has the browsers refetch the
    /// bootstrap document that carries it.
    #[test]
    fn a_setting_changed_on_the_terminal_ui_has_browsers_refetch() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut reloads = handle.subscribe_config_reloads();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        svc.fanout_reaction(
            &mut engine,
            &EventReaction::SettingsChanged,
            FollowupRouting::ByOrigin,
        );
        assert!(reloads.try_recv().is_ok());
    }

    #[test]
    fn the_drain_seam_carries_worker_finals_to_clients_and_nothing_else() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        // A reaction with no status of its own: the fanout must stay quiet, which
        // is what makes the positive case below mean something.
        svc.fanout_reaction(
            &mut engine,
            &EventReaction::RebuildLeftItems,
            FollowupRouting::ByOrigin,
        );
        assert!(
            statuses.try_recv().is_err(),
            "a view-refresh reaction is not news for a browser"
        );

        // A worker's final. This is the one a browser has to see: the operation it
        // reports may well have been started from the terminal, and "it finished"
        // is not terminal-only chatter.
        svc.fanout_reaction(
            &mut engine,
            &EventReaction::Status(dux_core::engine::StatusUpdate::info(
                "Pulled main.".to_string(),
            )),
            FollowupRouting::ByOrigin,
        );
        let emitted = statuses
            .try_recv()
            .expect("a worker-completing final must reach clients through the seam");
        assert_eq!(emitted.message, "Pulled main.");
        drop(handle);
    }

    /// A final that reports a change goes out after the workspace document that
    /// shows it, with no spine check in between: a browser reading the document
    /// when the final lands must not see the state from before.
    #[test]
    fn a_final_goes_out_after_the_document_that_shows_its_change() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let docs = handle.workspace_docs();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        engine.sessions.push(sample_session(
            "added-by-a-worker",
            "project-1",
            "a-new-agent",
            "/tmp/a-new-agent",
        ));
        svc.note_mutation();
        svc.fanout_reaction(
            &mut engine,
            &EventReaction::Status(dux_core::engine::StatusUpdate::info(
                "Added agent a-new-agent.".to_string(),
            )),
            FollowupRouting::RunEverything,
        );

        statuses.try_recv().expect("the final reaches clients");
        let doc = docs.borrow().clone().expect("a published document");
        assert!(doc.json.contains("added-by-a-worker"), "{}", doc.json);
        assert!(svc.spine_check.doc.json.contains("added-by-a-worker"));
        drop(handle);
    }

    /// A pruned agent whose exit detached it, as `prune_exited_ptys` would report.
    fn pruned_agent(label: &str) -> dux_core::engine::PrunedPty {
        dux_core::engine::PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: "s1".to_string(),
            owner: Some(dux_core::model::TerminalOwner::Session("s1".to_string())),
            agent_detached: true,
            label: label.to_string(),
            tab_closed: false,
            exit_success: Some(false),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: None,
        }
    }

    /// An agent that exits while the TERMINAL UI is the sweeper still reaches
    /// browsers, with the same notice and the same change gate the web layer's own
    /// sweep would have produced.
    ///
    /// The sweeps have one runner per process, so in concurrent mode
    /// `run_maintenance` does not run at all. Without this lane the "Agent exited."
    /// status is emitted by nobody, and the row's disappearance waits for the slow
    /// fingerprint backstop.
    #[test]
    fn a_prune_the_terminal_ui_swept_still_reaches_browsers() {
        let (_tmp, paths) = temp_paths();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        let before = svc.mutation_version;
        svc.note_drained_maintenance(&dux_core::background_serve::DrainedMaintenance {
            pruned: vec![pruned_agent("my-agent")],
            ..Default::default()
        });

        let emitted = statuses
            .try_recv()
            .expect("a browser must be told the agent exited");
        assert_eq!(emitted.message, "Agent \"my-agent\" exited.");
        assert_eq!(emitted.tone, "warning");
        // And the change gate is open, so the row's disappearance rides the NEXT
        // check (the fingerprint compare, ~250ms) instead of the ~2s backstop.
        assert_ne!(
            svc.mutation_version, before,
            "a prune must open the spine gate, or the vanished row waits for the backstop"
        );
        drop(handle);
    }

    /// A terminal-foreground change the terminal UI observed opens the gate too,
    /// and an unchanged refresh does not: the flag is the throttled sweep's own
    /// answer, not "the sweep ran".
    #[test]
    fn a_foreground_change_the_terminal_ui_observed_opens_the_gate() {
        let (_tmp, paths) = temp_paths();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);

        let before = svc.mutation_version;
        svc.note_drained_maintenance(&dux_core::background_serve::DrainedMaintenance::default());
        assert_eq!(
            svc.mutation_version, before,
            "a throttled or unchanged refresh must not reopen the gate every interval"
        );

        svc.note_drained_maintenance(&dux_core::background_serve::DrainedMaintenance {
            foregrounds_changed: true,
            ..Default::default()
        });
        assert_ne!(
            svc.mutation_version, before,
            "a changed foreground_cmd is spine state and must open the gate"
        );
        drop(handle);
    }

    fn sample_session(
        id: &str,
        project_id: &str,
        branch: &str,
        worktree: &str,
    ) -> dux_core::model::AgentSession {
        let now = chrono::Utc::now();
        dux_core::model::AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: Some(format!("{id}-title")),
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: project_id.to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: branch.to_string(),
                    initial_branch: branch.to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string(),
                },
            ),
        }
    }

    /// The server's startup auto-reopen pass: after `bootstrap_engine` (which
    /// settles restored statuses), every core-eligible candidate gets a real
    /// launch dispatched through the shared chokepoint, and nothing else does.
    /// The in-flight marker is the observable seam: `DispatchAgentLaunch`
    /// registers `InFlightKey::AgentLaunch(session id)` synchronously, while
    /// the actual provider spawn runs in a background worker this test never
    /// drains.
    #[test]
    fn startup_auto_reopen_dispatches_launches_for_eligible_sessions_only() {
        let (_tmp, paths) = temp_paths();
        // The global switch defaults OFF; the pass must honor the config file
        // the read-only bootstrap load reads.
        std::fs::write(&paths.config_path, "[ui]\nauto_reopen_agents = true\n").unwrap();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            // Eligible: reopen intent + per-agent opt-in + existing worktree.
            let mut eligible = sample_session(
                "s-reopen",
                "p1",
                "feat",
                paths.root.to_string_lossy().as_ref(),
            );
            eligible.auto_reopen_enabled = true;
            store.create_session(&eligible).unwrap();
            // Same intent but the per-agent opt-in is off: must be skipped.
            let opted_out = sample_session(
                "s-optout",
                "p1",
                "other",
                paths.root.to_string_lossy().as_ref(),
            );
            store.create_session(&opted_out).unwrap();
            for session in [&eligible, &opted_out] {
                store
                    .set_tab_desired_running(
                        session.slot_tab_id().as_str(),
                        dux_core::model::DesiredRunning::Running,
                    )
                    .unwrap();
            }
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");

        let launched = auto_reopen_agents_on_startup(&mut engine);

        assert_eq!(launched, 1, "exactly the eligible session launches");
        assert!(
            engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s-reopen"))
                    .to_owned()
            )),
            "the eligible session's launch must be dispatched (in-flight)"
        );
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "s-optout"
            ))),
            "the opted-out session must not launch"
        );
    }

    /// The server's start reads each agent's worktree record before it reopens anything: an
    /// agent whose record reads reopens, and one whose record cannot be read is left alone,
    /// alone, saying why.
    #[test]
    fn startup_auto_reopen_leaves_alone_only_an_agent_whose_record_cannot_be_read() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nauto_reopen_agents = true\n").unwrap();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            for id in ["s-read", "s-unread"] {
                let folder = paths.root.join(id);
                std::fs::create_dir_all(&folder).unwrap();
                let mut session = sample_session(id, "p1", id, folder.to_string_lossy().as_ref());
                session.auto_reopen_enabled = true;
                store.create_session(&session).unwrap();
                store
                    .set_tab_desired_running(
                        session.slot_tab_id().as_str(),
                        dux_core::model::DesiredRunning::Running,
                    )
                    .unwrap();
            }
        }
        let unreadable = rusqlite::Connection::open(&paths.sessions_db_path)
            .unwrap()
            .execute(
                "update worktree_records set dev = 'not a number' where id = \
                 (select worktree_id from agent_records where agent_id = 's-unread')",
                [],
            )
            .unwrap();
        assert_eq!(unreadable, 1, "the agent's worktree has a record");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");

        let launched = auto_reopen_agents_on_startup(&mut engine);

        let in_flight = |engine: &Engine, id: &str| {
            engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new(id))
                    .to_owned(),
            ))
        };
        assert_eq!(launched, 1);
        assert!(in_flight(&engine, "s-read"));
        assert!(!in_flight(&engine, "s-unread"));
        assert_eq!(engine.worktree_unconfirmed_prose("s-read"), None);
        let said = engine
            .worktree_unconfirmed_prose("s-unread")
            .expect("the agent whose record cannot be read is out of reach")
            .plain();
        assert!(
            said.contains("could not read its record of this agent's worktree"),
            "{said}"
        );
    }

    /// A config with auto-reopen on and the projects `p-alive` and `p-dead`,
    /// each a repository on `trunk`, and an auto-reopening agent in each folder,
    /// `s-alive` and `s-dead`; answers the folder of the `dead` pair.
    fn agents_and_projects_in_alive_and_dead(paths: &DuxPaths) -> std::path::PathBuf {
        let alive = paths.root.join("alive");
        let dead = paths.root.join("dead");
        for repo in [&alive, &dead] {
            std::fs::create_dir_all(repo).unwrap();
            let init = std::process::Command::new("git")
                .args(["init", "--quiet", "-b", "trunk"])
                .current_dir(repo)
                .status()
                .unwrap();
            assert!(init.success());
        }
        std::fs::write(
            &paths.config_path,
            format!(
                "[ui]\nauto_reopen_agents = true\n\n\
                 [[projects]]\nid = \"p-alive\"\npath = \"{}\"\nname = \"alive\"\n\n\
                 [[projects]]\nid = \"p-dead\"\npath = \"{}\"\nname = \"dead\"\n",
                alive.display(),
                dead.display()
            ),
        )
        .unwrap();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            for (id, project, folder) in
                [("s-alive", "p-alive", &alive), ("s-dead", "p-dead", &dead)]
            {
                let mut session =
                    sample_session(id, project, "feat", folder.to_string_lossy().as_ref());
                session.auto_reopen_enabled = true;
                store.create_session(&session).unwrap();
                store
                    .set_tab_desired_running(
                        session.slot_tab_id().as_str(),
                        dux_core::model::DesiredRunning::Running,
                    )
                    .unwrap();
            }
        }
        dead
    }

    /// A start of `dux server` with one agent and one project on a drive that
    /// stopped answering: the server comes up, the other agent reopens and the
    /// other project reads its branch, the silent pair stays listed with a
    /// sentence saying why, and once the drive answers both become what the
    /// start would have made them. The drive is a stand-in that holds dux's own
    /// question about the folder, not a mount.
    #[test]
    fn a_start_goes_on_without_a_folder_that_does_not_answer() {
        let (_tmp, paths) = temp_paths();
        let dead = agents_and_projects_in_alive_and_dead(&paths);
        let silenced = dux_core::folder_wait::silence(&dead);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let start_paths = paths.clone();
        let start = std::thread::spawn(move || {
            let mut engine = bootstrap_engine(&start_paths).expect("bootstrap");
            let launched = auto_reopen_agents_on_startup(&mut engine);
            let _ = started_tx.send(());
            (engine, launched)
        });
        // About two seconds for the folders, and the rest of a start.
        if started_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            drop(silenced);
            let _ = start.join();
            panic!("the start waited for the folder that does not answer");
        }
        let (mut engine, launched) = start.join().expect("the start");
        let slot = |engine: &Engine, id: &str| {
            engine
                .slot_tab_id_of(dux_core::ids::SessionIdRef::new(id))
                .to_owned()
        };
        let launching = |engine: &Engine, id: &str| {
            engine.is_in_flight(&InFlightKey::AgentLaunch(slot(engine, id)))
        };
        let project = |engine: &Engine, id: &str| {
            engine
                .projects
                .iter()
                .find(|project| project.id == id)
                .cloned()
                .expect("the project is listed")
        };
        let said_silent = |engine: &Engine| {
            engine
                .unsaid_notices()
                .iter()
                .filter(|notice| notice.message.contains("did not answer"))
                .count()
        };

        assert_eq!(launched, 1, "only the agent whose folder answered reopens");
        assert!(launching(&engine, "s-alive"));
        assert!(!launching(&engine, "s-dead"));
        let silent = engine.session_by_id("s-dead").expect("still listed");
        assert_eq!(silent.status, dux_core::model::SessionStatus::Detached);
        assert_eq!(project(&engine, "p-alive").current_branch, "trunk");
        let dead_project = project(&engine, "p-dead");
        assert!(
            !dead_project.path_missing,
            "silence is not a missing folder"
        );
        assert_eq!(dead_project.current_branch, "");
        assert_eq!(
            said_silent(&engine),
            0,
            "too early to call the drive silent"
        );
        silenced.pass_the_wait();
        engine.poll_start_folders();
        assert_eq!(
            said_silent(&engine),
            2,
            "one sentence for the agent, one for the project"
        );

        drop(silenced);
        let deadline = Instant::now() + Duration::from_secs(20);
        // The launch is counted when it is dispatched: it stays in flight only
        // until its result is handled, so a poll that looks for it can miss it.
        let mut late_launches = 0;
        while !(late_launches >= 1 && project(&engine, "p-dead").current_branch == "trunk") {
            assert!(
                Instant::now() < deadline,
                "the folder's answer never landed"
            );
            engine.poll_start_folders();
            while let Ok(event) = engine.worker_rx.try_recv() {
                let _ = engine.process_worker_event(event);
            }
            let late = engine.take_late_reopens();
            late_launches += reopen_at_startup(&mut engine, late);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            said_silent(&engine),
            0,
            "the sentences go once the folder answers"
        );
    }

    #[test]
    fn startup_auto_reopen_is_a_noop_with_the_global_switch_off() {
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            let mut eligible = sample_session(
                "s-reopen",
                "p1",
                "feat",
                paths.root.to_string_lossy().as_ref(),
            );
            eligible.auto_reopen_enabled = true;
            store.upsert_session(&eligible).unwrap();
        }
        // No config file: `ui.auto_reopen_agents` stays at its false default.
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        assert_eq!(auto_reopen_agents_on_startup(&mut engine), 0);
    }

    #[test]
    fn launch_agent_surfaces_closing_session_refusal_as_err() {
        // The chokepoint's closing-session refusal comes back as
        // `Ok(view { launched: false, .. })`, not an `Err`; the session-slot
        // branch of `launch_agent` must surface it as an `Err` carrying the
        // refusal's status message rather than reading only the dispatch
        // result.
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.closing_sessions.insert("s1".to_string());

        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_string();
        let err = launch_agent(&mut engine, &slot)
            .expect_err("closing session must refuse")
            .message;
        assert!(
            err.contains("being deleted"),
            "refusal message should be surfaced verbatim: {err}"
        );
    }

    /// A start names what is not there: a tab no agent has, or the agent a
    /// tab belongs to.
    #[test]
    fn launch_agent_names_the_tab_or_the_agent_that_is_not_there() {
        use dux_core::answer::{Reason, Subject};
        let (_tmp, paths) = temp_paths();
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.agent_tabs.insert(
            TabId::new("t-orphan".to_string()),
            dux_core::model::AgentTab {
                id: "t-orphan".to_string(),
                session_id: "s-gone".to_string(),
                provider: dux_core::model::ProviderKind::new("claude"),
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );

        let tab = launch_agent(&mut engine, "t-ghost").expect_err("no such tab");
        assert_eq!(
            (tab.reason, tab.subject, tab.message.as_str()),
            (Reason::Unknown, Some(Subject::Tab), "unknown tab t-ghost")
        );
        let agent = launch_agent(&mut engine, "t-orphan").expect_err("no such agent");
        assert_eq!(
            (agent.reason, agent.subject, agent.message.as_str()),
            (
                Reason::Unknown,
                Some(Subject::Session),
                "unknown session s-gone"
            )
        );
    }

    /// A tab whose launch worker cannot start, made or started, is dux's own
    /// failure and is answered 500, not as a refusal of what was asked.
    #[test]
    fn a_tab_whose_launch_cannot_start_is_a_failure() {
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_string();
        let answered = |error: WireError| {
            let status = axum::response::IntoResponse::into_response(crate::answer::Answer::from(
                WireFailure::from(error),
            ))
            .status();
            status.as_u16()
        };

        dux_core::engine::fail_next_worker_spawn();
        let made = create_agent_tab_inner(&mut engine, "s1", Some("claude".to_string()))
            .expect_err("the new tab's launch could not start");
        assert!(made.message.contains("injected test failure"), "{made:?}");
        assert_eq!(answered(made), 500);

        dux_core::engine::fail_next_worker_spawn();
        let started = start_agent_tab_request(&mut engine, &slot, None)
            .expect_err("the tab's launch could not start");
        assert!(
            started.message.contains("injected test failure"),
            "{started:?}"
        );
        assert_eq!(answered(started), 500);
    }

    /// Opening a dormant tab's socket starts it; when its launch cannot start,
    /// the socket is answered with why at once, and nothing waits on a launch.
    #[test]
    fn a_socket_start_whose_launch_cannot_start_is_answered_with_why() {
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_owned();
        let mut pending = Vec::new();
        let mut last_pr = None;
        let (mut status, _snap) = make_emitter();
        let (tx, rx) = oneshot::channel();

        dux_core::engine::fail_next_worker_spawn();
        handle_subscribe(
            &mut engine,
            &mut pending,
            &mut last_pr,
            &mut status,
            on_screen(slot.as_str().to_string()),
            tx,
        );

        assert!(pending.is_empty(), "no launch may be waited on");
        match rx.blocking_recv().expect("a reply") {
            Ok(_) => panic!("a tab whose launch could not start has no terminal to show"),
            Err(err) => assert!(err.contains("injected test failure"), "{err}"),
        }
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot)),
            "no launch is left marked as running"
        );
    }

    /// Opening a tab's PTY socket is what starts a dormant tab in one click, and
    /// that is exactly why it must refuse a tab whose last run FAILED: otherwise
    /// a tab that cannot come up relaunches on every passive attach (a retrying
    /// socket, a second browser that still had the pane open) forever. The
    /// explicit start route is the way past it, and it clears the verdict first.
    /// The refusal is also SAID: the socket's close code is the client's
    /// do-not-retry rule and carries no room for a reason, so the sentence rides
    /// the keyed status controller and reaches the browser as a toast.
    #[test]
    fn subscribing_does_not_launch_a_failed_tab_or_one_another_change_holds() {
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_owned();
        engine.mark_tab_run_failed(
            &slot,
            dux_core::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );

        let mut pending = Vec::new();
        let mut last_pr = None;
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );
        let (tx, rx) = oneshot::channel();
        handle_subscribe(
            &mut engine,
            &mut pending,
            &mut last_pr,
            &mut status,
            on_screen(slot.as_str().to_string()),
            tx,
        );

        let emitted = status_rx.try_recv().expect("the refusal is said out loud");
        assert_eq!(emitted.tone, "warning");
        assert!(
            emitted.message.contains("Start it explicitly"),
            "the toast must name the way forward: {}",
            emitted.message
        );
        assert_eq!(
            emitted.key.as_deref(),
            Some(format!("tab-open-{}", slot.as_str()).as_str()),
            "keyed on the tab, so a second refused attach replaces the toast"
        );
        assert!(pending.is_empty(), "no launch may be waited on");
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot.clone())),
            "no launch may be dispatched by a passive attach onto a failed tab"
        );
        match rx.blocking_recv().expect("a reply") {
            Ok(_) => panic!("subscribing a failed tab must be refused"),
            Err(err) => assert!(
                err.contains("Start it explicitly"),
                "the refusal must name the way forward: {err}"
            ),
        }

        // A tab whose agent another surface's followed change holds (here a
        // stop) is not launched by a passive attach either, and the refusal
        // names that operation.
        engine.clear_tab_run_failure(slot.as_ref_id());
        engine.open_operation("op-held", OperationKind::AgentStop);
        engine
            .operations
            .admit(
                Some("op-held"),
                &[],
                &[dux_core::operations::Hold::exclusive(
                    dux_core::engine::InFlightKey::Agent("s1".to_string()),
                )],
            )
            .unwrap();
        let (tx, rx) = oneshot::channel();
        handle_subscribe(
            &mut engine,
            &mut pending,
            &mut last_pr,
            &mut status,
            on_screen(slot.as_str().to_string()),
            tx,
        );
        assert!(pending.is_empty(), "no launch may be waited on");
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot.clone())),
            "no launch may be dispatched under another change's hold"
        );
        match rx.blocking_recv().expect("a reply") {
            Ok(_) => panic!("subscribing a held tab must be refused"),
            Err(err) => assert!(err.contains("op-held"), "{err}"),
        }
    }

    /// A subscribe from a pane on screen, as every subscribe was before
    /// panes could be mounted off screen.
    fn on_screen(tab_id: impl Into<String>) -> Subscribe {
        Subscribe {
            tab_id: tab_id.into(),
            viewed: PaneVisibility::OnScreen,
        }
    }

    /// A pane mounted off screen opens its socket naming itself not viewed:
    /// that subscribe leaves the tab's attention flag up, stamps nothing and
    /// starts no foreground check, while a subscribe with the flag behaves as
    /// every subscribe always has. (The tab's last run failed so neither
    /// subscribe launches anything; looking at it is decided first.)
    #[test]
    fn only_a_subscribe_from_a_pane_on_screen_counts_as_looking_at_the_tab() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let slot = engine.sessions[0].slot_tab_id().to_string();
        engine.mark_tab_run_failed(
            dux_core::ids::TabIdRef::new(&slot),
            dux_core::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );
        engine.needs_attention.insert(TabId::new(slot.clone()));
        let mut pending = Vec::new();
        let mut last_pr = None;
        let (status_tx, _status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );
        let mut subscribe = |engine: &mut Engine, last_pr: &mut Option<String>, viewed| {
            let (tx, _rx) = oneshot::channel();
            handle_subscribe(
                engine,
                &mut pending,
                last_pr,
                &mut status,
                Subscribe {
                    tab_id: slot.clone(),
                    viewed,
                },
                tx,
            );
        };

        subscribe(&mut engine, &mut last_pr, PaneVisibility::OffScreen);
        assert!(
            engine.tab_needs_attention(&slot),
            "a hidden pane leaves the flag up"
        );
        assert!(!engine.agent_viewed.contains_key(TabIdRef::new(&slot)));
        assert_eq!(last_pr, None, "and starts no foreground check");

        subscribe(&mut engine, &mut last_pr, PaneVisibility::OnScreen);
        assert!(!engine.tab_needs_attention(&slot));
        assert!(engine.agent_viewed.contains_key(TabIdRef::new(&slot)));
        assert_eq!(last_pr.as_deref(), Some("s1"));
    }

    /// Coming on screen is looking at the tab, whoever owns its pty: it
    /// clears the flag, re-arms the suppression and starts the foreground
    /// check; coming on screen again for the agent already in focus gets the
    /// ordinary cadence; a terminal id is a no-op.
    #[test]
    fn coming_on_screen_is_looking_at_the_tab() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let slot = engine.sessions[0].slot_tab_id().to_string();
        engine.needs_attention.insert(TabId::new(slot.clone()));
        let mut last_pr = None;

        assert_eq!(
            note_tab_looked_at(&mut engine, &mut last_pr, &slot),
            Some(LookedAtCheck::Foreground)
        );
        assert!(!engine.tab_needs_attention(&slot));
        assert!(engine.agent_viewed.contains_key(TabIdRef::new(&slot)));
        assert_eq!(
            note_tab_looked_at(&mut engine, &mut last_pr, &slot),
            Some(LookedAtCheck::Cadence)
        );
        assert_eq!(
            note_tab_looked_at(&mut engine, &mut last_pr, "term-1"),
            None
        );
        assert_eq!(last_pr.as_deref(), Some("s1"));
    }

    /// A tab a working-copy recreate is restarting is dormant while its old
    /// process shuts down, and it is the restart's to start: opening its pane
    /// does not launch it, and says why, and neither does the explicit start.
    #[test]
    fn a_tab_a_recreate_is_restarting_is_not_launched_by_its_pane_or_a_start() {
        let (_tmp, paths) = temp_paths();
        let worktree = paths.root.join("gone");
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    worktree.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.projects.push(dux_core::model::Project {
            id: "p1".to_string(),
            name: "p1".to_string(),
            path: paths.root.to_string_lossy().into_owned(),
            explicit_default_provider: None,
            default_provider: dux_core::model::ProviderKind::new("claude"),
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: dux_core::model::ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        });
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), dux_core::git::FolderRepoStatus::Missing);
        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_owned();
        engine.providers.insert(
            slot.clone(),
            PtyClient::spawn_with_env("cat", &[], &paths.root, 24, 80, 1000, &[]).expect("spawn"),
        );
        engine
            .begin_recreate_working_copy("s1", dux_core::engine::TabsAfterRecreate::Restart)
            .expect("the recreate starts");
        engine.process_worker_event(dux_core::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            finished: std::time::Instant::now(),
            identity: None,
            outcome: Ok(dux_core::working_copy::RecreatedBranch::CheckedOut),
        });
        assert!(
            !engine.providers.contains_key(slot.as_ref_id()),
            "the restart is shutting the old process down"
        );

        let mut pending = Vec::new();
        let mut last_pr = None;
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );
        let (tx, rx) = oneshot::channel();
        handle_subscribe(
            &mut engine,
            &mut pending,
            &mut last_pr,
            &mut status,
            on_screen(slot.as_str().to_string()),
            tx,
        );
        let said = "is being restarted after its working copy was recreated";
        let emitted = status_rx.try_recv().expect("the refusal is said out loud");
        assert!(emitted.message.contains(said), "{}", emitted.message);
        assert_eq!(
            emitted.key.as_deref(),
            Some(format!("tab-launch-{}", slot.as_str()).as_str())
        );
        assert!(pending.is_empty(), "no launch may be waited on");
        match rx.blocking_recv().expect("a reply") {
            Ok(_) => panic!("subscribing a tab being restarted must be refused"),
            Err(err) => assert!(err.contains(said), "{err}"),
        }
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot.clone())),
            "nothing was launched"
        );

        let err = launch_agent(&mut engine, slot.as_str())
            .expect_err("the start is refused")
            .message;
        assert!(err.contains(said), "{err}");
        assert!(!engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot)));
    }

    /// An engine whose agent has already had its slot promoted: the claude tab
    /// that held the slot is closed over a codex extra, so the slot is a
    /// row-backed tab called `t2` whose id is not the session id. This is the
    /// shape the web's launch and subscribe paths have to route correctly.
    fn engine_with_a_promoted_codex_slot(paths: &DuxPaths) -> Engine {
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            let mut session =
                sample_session("s1", "p1", "feat", paths.root.to_string_lossy().as_ref());
            session.started_providers = vec!["claude".into(), "codex".into()];
            store.create_session(&session).unwrap();
            store
                .insert_agent_tab(&dux_core::model::AgentTab {
                    id: "t2".to_string(),
                    session_id: "s1".to_string(),
                    provider: dux_core::model::ProviderKind::new("codex"),
                    sort_order: 1,
                    created_at: chrono::Utc::now(),
                })
                .unwrap();
        }
        let mut engine = bootstrap_engine(paths).expect("bootstrap");
        let outcome = engine.close_tab("s1", "s1-slot").expect("promotion");
        assert_eq!(
            outcome.promoted.as_deref(),
            Some(dux_core::ids::TabIdRef::new("t2")),
            "fixture precondition: the codex tab is in the slot now"
        );
        engine
    }

    /// The web launches a subscribed id through one of two arms, and the arm is
    /// chosen by the slot resolver rather than by the id's shape. A promoted
    /// slot must take the SESSION-SLOT arm: it is the agent's own tab now, so its
    /// launch is the agent's reconnect, not a tab-scoped relaunch.
    ///
    /// The agent is mid-deletion on purpose. Both arms refuse that, in different
    /// words, and the wording is what makes the arm observable without spawning
    /// a provider.
    #[test]
    fn launch_agent_after_a_promotion_takes_the_session_slot_arm() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_a_promoted_codex_slot(&paths);
        engine.closing_sessions.insert("s1".to_string());

        let err = launch_agent(&mut engine, "t2")
            .expect_err("closing session must refuse")
            .message;

        assert!(
            err.contains("cannot be launched"),
            "the session-slot arm's refusal (the dispatch chokepoint's) is expected: {err}"
        );
        assert!(
            !err.contains("not launching its tab"),
            "that is the EXTRA-tab arm's refusal, so the promoted slot took the wrong arm: {err}"
        );
    }

    /// The passive-attach refusal is keyed by tab, and a promoted slot is just
    /// another tab id there: subscribing to one whose last run failed must
    /// refuse rather than relaunch it on every retry.
    #[test]
    fn subscribing_a_promoted_slot_whose_last_run_failed_is_refused() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_a_promoted_codex_slot(&paths);
        engine.mark_tab_run_failed(
            dux_core::ids::TabIdRef::new("t2"),
            dux_core::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );

        let mut pending = Vec::new();
        let mut last_pr = None;
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );
        let (tx, rx) = oneshot::channel();
        handle_subscribe(
            &mut engine,
            &mut pending,
            &mut last_pr,
            &mut status,
            on_screen("t2".to_string()),
            tx,
        );

        let emitted = status_rx.try_recv().expect("the refusal is said out loud");
        // The browser reads a warning under `tab-launch-` as a launch that failed
        // and removed its tab; this tab stays, so its refusal has a key of its own.
        assert_eq!(
            emitted.key.as_deref(),
            Some("tab-open-t2"),
            "keyed on the promoted tab's own id, apart from its launches"
        );
        assert!(pending.is_empty(), "no launch may be waited on");
        assert!(
            !engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(TabId::new(
                "t2"
            ))),
            "a passive attach onto a failed promoted slot must not relaunch it"
        );
        assert!(rx.blocking_recv().expect("a reply").is_err());
    }

    /// How the pty in [`pruned`] went away.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Ending {
        /// Its tab was closed, with two tabs left.
        TabClosed,
        /// It stopped and left its tab dormant.
        Dormant,
        /// Its agent was detached.
        Detached,
    }

    fn pruned(kind: PrunedPtyKind, ending: Ending) -> dux_core::engine::PrunedPty {
        let detached = ending == Ending::Detached;
        let tab_closed = ending == Ending::TabClosed;
        dux_core::engine::PrunedPty {
            kind,
            id: "t1".to_string(),
            owner: None,
            agent_detached: detached,
            label: "Claude".to_string(),
            tab_closed,
            exit_success: Some(tab_closed),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            // Two tabs left, so the notice claims nothing about the pane.
            closed_tab: tab_closed.then(|| dux_core::engine::ClosedTabExit {
                provider: "claude".to_string(),
                agent_label: "feat/x".to_string(),
                slot_provider: "codex".to_string(),
                tabs_remaining: 2,
                conversation_left: None,
            }),
        }
    }

    /// A reaping whose row leaves the screen still says so; a reaping that
    /// leaves something behind has to explain itself too.
    #[test]
    fn a_reaped_pty_is_announced_whenever_a_tab_row_or_a_pill_is_involved() {
        let closed = prune_wire_status(&pruned(PrunedPtyKind::Agent, Ending::TabClosed))
            .expect("every clean tab exit is announced");
        assert_eq!(closed.tone, "info");
        assert_eq!(
            closed.message,
            "Tab (claude) of agent \"feat/x\" exited cleanly and was closed."
        );
        assert!(!closed.quiet_on.web);

        assert_eq!(
            prune_wire_status(&pruned(PrunedPtyKind::Terminal, Ending::Dormant)),
            None,
            "the terminal's row left the sidebar in the same sweep"
        );

        let dormant = prune_wire_status(&pruned(PrunedPtyKind::Agent, Ending::Dormant))
            .expect("a dormant pill is indistinguishable from a never-launched one");
        assert_eq!(dormant.tone, "info");
        assert!(dormant.message.contains("Tab (Claude) exited."));
        assert!(!dormant.quiet_on.web, "there is nothing else to say it");

        let detached = prune_wire_status(&pruned(PrunedPtyKind::Agent, Ending::Detached))
            .expect("losing the whole agent stays a warning");
        assert_eq!(detached.tone, "warning");
        assert!(detached.message.contains("exited."));
        assert!(!detached.quiet_on.web);
    }

    /// With one tab left the pane can only be showing it, so the notice names
    /// the provider the pane fell back to.
    #[test]
    fn a_closed_tab_that_leaves_one_behind_names_what_the_pane_shows() {
        let mut closed = pruned(PrunedPtyKind::Agent, Ending::TabClosed);
        closed.closed_tab = Some(dux_core::engine::ClosedTabExit {
            provider: "claude".to_string(),
            agent_label: "feat/x".to_string(),
            slot_provider: "codex".to_string(),
            tabs_remaining: 1,
            conversation_left: None,
        });

        let status = prune_wire_status(&closed).expect("nothing else is left to say it");

        assert_eq!(status.tone, "info");
        assert_eq!(
            status.message,
            "Tab (claude) of agent \"feat/x\" exited cleanly and was closed; the pane now shows \
             its codex tab."
        );
        assert!(!status.quiet_on.web);
    }

    /// A refused resume says so, in the provider's own words. The toast is the
    /// only place the user sees them: the pane they were printed in is gone.
    #[test]
    fn a_refused_resume_warning_quotes_the_provider() {
        let mut refused = pruned(PrunedPtyKind::Agent, Ending::Detached);
        refused.label = "feat/x".to_string();
        refused.refused_resume_excerpt = Some(vec![
            "Resuming your conversation.".to_string(),
            "Looking for a session to continue.".to_string(),
            "Found session 9f2 for this directory.".to_string(),
            "That session cannot be continued here.".to_string(),
            "Your most recent conversation is running in the background.".to_string(),
            "Use `claude agents` to attach to it.".to_string(),
        ]);
        let status = prune_wire_status(&refused).expect("a detaching exit is still a warning");
        assert_eq!(status.tone, "warning");
        assert_eq!(
            status.message,
            "Agent \"feat/x\" could not resume its previous session; the provider said: \u{2026} \
             Your most recent conversation is running in the background. Use `claude agents` to \
             attach to it. Open the agent to see the full output, or start a fresh session."
        );
    }

    /// The quiet flag is honored at the one gate, so a status marked quiet
    /// reaches neither the live broadcast nor the replay snapshot a joining tab
    /// reads.
    #[test]
    fn a_quiet_status_is_neither_broadcast_nor_replayed() {
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );

        let _ =
            status.send(WireStatus::new("info", "the pane you are looking at moved").quiet_web());
        assert!(
            status_rx.try_recv().is_err(),
            "a quiet status raises no toast"
        );
        assert!(
            snapshot_rx.borrow().is_empty(),
            "and never joins the snapshot replayed to a new tab"
        );

        let _ = status.send(WireStatus::new("info", "loud"));
        assert_eq!(
            status_rx
                .try_recv()
                .expect("an unmarked status still goes out")
                .message,
            "loud"
        );
    }

    /// The surfaces decide separately: a status the terminal UI withholds is
    /// still a toast here, and a quieted keyed final still takes its spinner
    /// down rather than stranding it.
    #[test]
    fn the_web_shows_a_status_the_terminal_ui_quiets_and_retires_a_quiet_final() {
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, mut clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let operations = dux_core::operations::Operations::default();
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            operations.clone(),
        );
        let policy = dux_core::operations::OperationPolicy {
            unknown_after: Duration::from_secs(60),
            retention: Duration::from_secs(60),
        };
        operations.open(
            "op-start",
            dux_core::operations::OperationKind::AgentStart,
            policy,
            Instant::now(),
        );
        operations.await_key("op-start", "launch:a");

        let mut tui_quiet = WireStatus::new("info", "the status line withholds this");
        tui_quiet.quiet_on = QuietSurfaces::TUI;
        let _ = status.send(tui_quiet);
        assert_eq!(
            status_rx
                .try_recv()
                .expect("quieting the terminal UI must not quiet the web")
                .message,
            "the status line withholds this"
        );

        let _ = status.send(WireStatus::keyed("launch:a", "busy", "Launching..."));
        let _ = status_rx.try_recv();
        let mut done = WireStatus::keyed("launch:a", "info", "launched");
        done.quiet_on = QuietSurfaces::BOTH;
        let _ = status.send(done);
        assert!(
            status_rx.try_recv().is_err(),
            "the quieted final raises no toast"
        );
        assert_eq!(
            clear_rx.try_recv().expect("the spinner is taken down"),
            Some("launch:a".to_string())
        );
        // Withheld from the screen, still the outcome of the change a client is
        // waiting on.
        let record = operations.view("op-start", Instant::now()).unwrap();
        assert_eq!(
            record.state,
            dux_core::operations::OperationState::Succeeded
        );
        assert_eq!(record.message, "launched");
    }

    /// Only an info may be withheld. A warning reports something the screen
    /// cannot be standing in for, so the flag does not apply to it.
    #[test]
    fn a_warning_marked_quiet_is_still_broadcast() {
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );

        let mut warning = WireStatus::new("warning", "git is failing");
        warning.quiet_on = QuietSurfaces::BOTH;
        let _ = status.send(warning);

        assert_eq!(
            status_rx
                .try_recv()
                .expect("a warning is never withheld")
                .message,
            "git is failing"
        );
        assert!(!snapshot_rx.borrow().is_empty());
    }

    /// A sticky busy waits for the user and refuses to be retired, so a quiet
    /// final against one is shown rather than withheld: a spinner nothing
    /// retires is worse than a toast nobody needed.
    #[test]
    fn a_quiet_final_that_cannot_retire_its_busy_is_broadcast_instead() {
        let (status_tx, mut status_rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            status_tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );

        let _ = status.send(WireStatus::keyed("launch:a", "busy", "Launching...").sticky());
        let _ = status_rx.try_recv();

        let mut done = WireStatus::keyed("launch:a", "info", "launched");
        done.quiet_on = QuietSurfaces::BOTH;
        let _ = status.send(done);

        assert_eq!(
            status_rx
                .try_recv()
                .expect("the final must be shown rather than strand the spinner")
                .message,
            "launched"
        );
    }

    /// The per-tab REST verbs (`DELETE`, `PATCH`, `POST .../start`) accept a tab
    /// either because it IS the session's slot or because its stored row belongs
    /// to that session. A promoted slot passes on the first test and, by design,
    /// fails the second: its row is the slot row, so it is no longer an extra.
    /// Both halves are asserted, because a route that only asked the second
    /// question would 404 the agent's own tab.
    #[tokio::test]
    async fn the_per_tab_routes_still_recognise_a_promoted_slot() {
        let (tmp, paths) = temp_paths();
        let engine = engine_with_a_promoted_codex_slot(&paths);
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        assert_eq!(
            handle.slot_tab_id("s1".to_string()).await,
            Ok(Some("t2".to_string()))
        );
        assert_eq!(handle.is_slot_tab("s1".to_string(), "t2").await, Ok(true));
        assert_eq!(handle.is_slot_tab("s1".to_string(), "s1").await, Ok(false));
        assert_eq!(
            handle.tab_session("t2".to_string()).await,
            Ok(None),
            "the promoted slot is not an extra tab any more"
        );
    }

    #[tokio::test]
    async fn apply_wire_toggle_reflects_in_spine_and_emits_sessions_change() {
        let (tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // Subscribe to spine changes BEFORE the mutation so we observe the loop's
        // fingerprint detection fire `SpineChange::Sessions`.
        let mut spine_rx = handle.subscribe_spine_changes();

        let outcome = handle
            .apply_wire(WireCommand::ToggleAgentAutoReopen {
                session_id: "s1".to_string(),
                enabled: true,
            })
            .await
            .expect("apply");
        assert!(outcome.status.is_some());

        // The session toggle changes the sessions half of the spine, so the loop
        // emits `SpineChange::Sessions`.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let saw_sessions = loop {
            match tokio::time::timeout(std::time::Duration::from_millis(200), spine_rx.recv()).await
            {
                Ok(Ok(SpineChange::Sessions)) => break true,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break false,
                Ok(Ok(SpineChange::Projects) | Err(_)) | Err(_) => {}
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
        };
        assert!(saw_sessions, "toggle must fire SpineChange::Sessions");

        // The spine read now reflects the toggle.
        let spine = handle.spine().await.expect("spine");
        let session = spine
            .sessions
            .iter()
            .find(|s| s.id == "s1")
            .expect("session s1 present");
        assert!(
            session.auto_reopen_enabled,
            "the spine must reflect the auto-reopen toggle"
        );
    }

    #[tokio::test]
    async fn apply_wire_status_is_broadcast_live_and_briefly_replayable() {
        // A synchronous command result is ALSO published to the live broadcast,
        // not just returned to the requester, so it reaches every client that is
        // currently attached, AND it enters the snapshot so a socket that
        // dropped across the command still learns the outcome when it comes
        // back. It stops being replayable on `FINAL_REPLAY_WINDOW`, which the
        // controller and emitter tests pin with a controlled clock rather than
        // by making this one wait thirty seconds.
        let (tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // Subscribe to the LIVE broadcast before issuing the command: the
        // broadcast is now the ONLY delivery path for a final, so a regression
        // that dropped it would leave the status reaching nobody at all.
        let mut status_rx = handle.subscribe_status();

        let outcome = handle
            .apply_wire(WireCommand::ToggleAgentAutoReopen {
                session_id: "s1".to_string(),
                enabled: true,
            })
            .await
            .expect("apply");
        // The reply still carries the status (the requester's instant ack)…
        let want = outcome.status.expect("command produced a status").message;

        // …and the snapshot a reconnecting client would read holds it too.
        let snap = handle.status_snapshot();
        assert!(
            snap.iter().any(|s| s.message == want),
            "a just-finished command's status must be replayable: {snap:?}"
        );

        // …AND it is delivered live on the broadcast to every connected client.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let delivered = loop {
            match tokio::time::timeout(std::time::Duration::from_millis(200), status_rx.recv())
                .await
            {
                Ok(Ok(s)) if s.message == want => break true,
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break false,
                Ok(Ok(_) | Err(_)) | Err(_) => {}
            }
            if std::time::Instant::now() >= deadline {
                break false;
            }
        };
        assert!(
            delivered,
            "command status was not broadcast to live clients"
        );
    }

    #[tokio::test]
    async fn shutdown_acks_and_stops_the_engine_thread() {
        let (_tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        // A `cat`-backed companion terminal that must be SIGTERMed on shutdown.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        let (handle, join) = spawn_engine_thread_with_tick(engine, Duration::from_millis(5));

        // Shutdown should ack quickly: cat exits on SIGTERM well inside the grace
        // window, so the configured shutdown_timeout_seconds is never reached.
        tokio::time::timeout(std::time::Duration::from_secs(5), handle.shutdown())
            .await
            .expect("shutdown acked");

        // The engine thread has stopped, so further requests fail.
        let res = handle
            .apply_wire(WireCommand::ToggleAgentAutoReopen {
                session_id: "s1".to_string(),
                enabled: true,
            })
            .await;
        assert!(res.is_err(), "requests should fail after shutdown");

        // The thread should have exited; join in a blocking task to avoid blocking
        // the async runtime.
        tokio::task::spawn_blocking(move || join.join())
            .await
            .expect("join task")
            .expect("engine thread joined");
    }

    // -----------------------------------------------------------------------
    // StatusEmitter unit tests (no Engine, no I/O, channels only)
    // -----------------------------------------------------------------------

    /// Build a `StatusEmitter` directly from inline channels (no engine needed)
    /// so the shape of the struct and its snapshot behaviour can be tested
    /// without spawning a thread. Mirrors the channel setup in
    /// `build_actor_channels`.
    fn make_emitter() -> (StatusEmitter, watch::Receiver<Vec<KeyedWireStatus>>) {
        let (tx, _rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, _crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let emitter = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        (emitter, snap_rx)
    }

    /// An emitter with nobody connected, which is the state the hold rule is
    /// about: the terminal UI serving in its background with no browser open.
    fn emitter_with_nobody_watching() -> StatusEmitter {
        let (tx, _rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, _crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, _snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            watchers: Arc::new(AtomicUsize::new(0)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        }
    }

    /// A change the command line made whose `config.toml` write failed is
    /// answered as not made, and its sentence still reaches the terminal UI's
    /// status line.
    #[test]
    fn a_command_line_change_whose_write_failed_still_reaches_the_terminal_ui() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(tmp.path());
        engine.config_writer = dux_core::config_queue::ConfigWriteQueue::with_dead_writer();
        let mut emitter = emitter_with_nobody_watching();
        emitter.keep_for_terminal_from_now();
        let (reload_tx, _reloads) = broadcast::channel::<()>(4);
        let mut disk_ahead = false;
        let (reply, mut answer) = oneshot::channel();
        handle_apply_wire_request(
            &mut engine,
            WireCommand::SetGlobalEnvVar {
                name: "NEW".to_string(),
                value: "1".to_string(),
            },
            reply,
            WireOrigin {
                scope: StatusScope::All,
                operation: None,
                asker: RowAsker::default(),
            },
            &mut emitter,
            &reload_tx,
            &mut disk_ahead,
        );
        let outcome = answer.try_recv().expect("answered").expect("not refused");
        assert_eq!(
            outcome.not_made,
            Some(dux_core::wire::NotMade::Failed),
            "{outcome:?}"
        );
        let kept = emitter.take_for_terminal();
        assert!(
            kept.iter().any(|status| status.tone == "error"
                && status
                    .message
                    .starts_with("The global environment variables were not saved")),
            "{kept:?}"
        );
    }

    #[test]
    fn a_named_status_keeps_its_segments_in_the_replay_snapshot_and_the_record_it_finishes() {
        let (mut e, snap) = make_emitter();
        e.operations.open(
            "checkout",
            dux_core::operations::OperationKind::ProjectAdd,
            dux_core::operations::OperationPolicy {
                unknown_after: Duration::from_secs(60),
                retention: Duration::from_secs(60),
            },
            Instant::now(),
        );
        let named =
            dux_core::status_text!["Checked out ", q("main"), " for project ", q("app"), "."];
        let _ = e.send(WireStatus::keyed("checkout", "info", named.clone()));
        let snapshot = snap.borrow().clone();
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].message, named.message());
        assert_eq!(snapshot[0].segments.as_deref(), named.segments());
        let record = e.operations.view("checkout", Instant::now()).unwrap();
        assert_eq!(record.message, "Checked out \"main\" for project \"app\".");
        assert_eq!(record.segments.as_deref(), named.segments());
    }

    #[test]
    fn a_named_busy_is_re_broadcast_with_its_segments_on_a_heartbeat() {
        let (tx, mut rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, _crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, _snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let live = dux_core::statusline::LiveStatusKeys::default();
        live.register("pull");
        let mut e = StatusEmitter::new(
            tx,
            clear_tx,
            snap_tx,
            Arc::new(AtomicUsize::new(1)),
            live,
            dux_core::operations::Operations::default(),
        );
        let busy = dux_core::status_text!["Pulling ", q("main"), "\u{2026}"];
        let _ = e.send(WireStatus::keyed("pull", "busy", busy.clone()));
        let _ = rx.try_recv();
        e.tick(Instant::now() + LAUNCH_TIMEOUT);
        let again = rx.try_recv().expect("the live busy is re-sent");
        assert_eq!(again.segments.as_deref(), busy.segments());
    }

    #[test]
    fn an_error_raised_into_an_empty_room_waits_for_the_first_page_to_open() {
        // While the terminal UI serves in its background, an engine error can be
        // raised with no browser open, and the browser that opens later must
        // still learn it existed.
        let mut e = emitter_with_nobody_watching();
        let _ = e.send(WireStatus::keyed("pr", "error", "gh could not resolve it"));
        e.tick(Instant::now() + dux_core::statusline::FINAL_REPLAY_WINDOW);

        let first = e.take_late_finals();
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0].message, "gh could not resolve it");
        assert_eq!(first[0].tone, "error");
        assert!(
            e.take_late_finals().is_empty(),
            "the second page to open is not told again"
        );
    }

    #[test]
    fn an_error_raised_while_a_page_was_open_is_not_held() {
        // It was broadcast live to the browser that was there, so holding it
        // would re-toast the same news at the next page load.
        let (mut e, _snap) = make_emitter();
        let _ = e.send(WireStatus::keyed("pr", "error", "gh could not resolve it"));
        e.tick(Instant::now() + dux_core::statusline::FINAL_REPLAY_WINDOW);

        assert_eq!(e.take_late_finals(), Vec::<KeyedWireStatus>::new());
    }

    #[test]
    fn emitter_snapshot_holds_all_open_keyed_statuses() {
        // Both a keyed "pull" busy and a keyed "launch" busy must appear in the
        // snapshot together so a reconnecting client receives every active toast,
        // not just the latest one.
        let (mut e, snap_rx) = make_emitter();
        let _ = e.send(WireStatus::keyed("pull", "busy", "Pulling\u{2026}"));
        let _ = e.send(WireStatus::keyed("launch", "busy", "Launching\u{2026}"));
        let snap = snap_rx.borrow().clone();
        assert_eq!(snap.len(), 2, "snapshot must list both open busys");
        assert!(
            snap.iter().any(|s| s.key.as_deref() == Some("pull")),
            "pull must appear in snapshot"
        );
        assert!(
            snap.iter().any(|s| s.key.as_deref() == Some("launch")),
            "launch must appear in snapshot"
        );
    }

    #[test]
    fn emitter_snapshot_carries_busys_and_recent_finals_then_drops_the_finals() {
        // The replay contract in one test. The snapshot is what a NEW or a
        // RECONNECTING `/ws/events` connection is handed, so it must contain
        // work still in flight plus outcomes recent enough that the tab which
        // missed them is the same session, and nothing older.
        let (mut e, snap_rx) = make_emitter();
        let _ = e.send(WireStatus::keyed("pull", "busy", "Pulling\u{2026}"));
        let _ = e.send(WireStatus::keyed("push", "error", "Push to remote failed."));
        let _ = e.send(WireStatus::keyed("commit", "info", "Committed."));
        let _ = e.send(WireStatus::new("warning", "Heads up."));

        assert_eq!(
            snap_rx.borrow().len(),
            4,
            "everything is replayable at first: {:?}",
            snap_rx.borrow()
        );

        // A tick inside the window changes nothing: a reconnect landing here
        // still learns how the two finished operations ended, and the in-flight
        // pull is still a spinner.
        e.tick(Instant::now() + Duration::from_secs(5));
        let snap = snap_rx.borrow().clone();
        assert_eq!(
            snap.len(),
            4,
            "a reconnect inside the window is owed the finals"
        );
        assert!(
            snap.iter()
                .any(|s| s.key.as_deref() == Some("pull") && s.tone == "busy"),
            "the in-flight operation is still in flight: {snap:?}"
        );

        // Past the window the finals are gone. The pull is a WARNING rather than
        // a busy, and that is not incidental: `LAUNCH_TIMEOUT` (20s) is shorter
        // than `FINAL_REPLAY_WINDOW` (30s), so a busy that reaches the window has
        // already been upgraded by the stranded-busy rule. A busy outliving the
        // window on its own is pinned in core, where the two timeouts can be
        // driven apart.
        assert!(
            LAUNCH_TIMEOUT < FINAL_REPLAY_WINDOW,
            "the note above assumes this"
        );
        e.tick(Instant::now() + FINAL_REPLAY_WINDOW + Duration::from_secs(1));
        let snap = snap_rx.borrow().clone();
        assert_eq!(
            snap.len(),
            1,
            "only the live operation's slot is left: {snap:?}"
        );
        assert_eq!(snap[0].key.as_deref(), Some("pull"));
        assert!(
            !snap.iter().any(|s| s.key.as_deref() == Some("push")),
            "the aged error must not be replayable: {snap:?}"
        );

        // And a final ends the operation on its slot: no orphan spinner remains.
        let _ = e.send(WireStatus::keyed(
            "pull",
            "error",
            "Pull from remote failed.",
        ));
        let snap = snap_rx.borrow().clone();
        assert_eq!(snap.len(), 1, "the final replaced what was there: {snap:?}");
        assert_eq!(snap[0].tone, "error");
    }

    #[test]
    fn emitter_clear_dismisses_a_keyed_busy_and_broadcasts_its_key() {
        // The path behind `EngineRequest::ClearStatus` (the release-notes
        // route's success final): an explicit clear must drop the keyed entry
        // from the snapshot AND broadcast the key so the WS forwarder sends
        // `StatusCleared`, dismissing the busy toast without a success toast.
        let (tx, _rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, mut crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let mut e = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        e.operations.open(
            "notes",
            dux_core::operations::OperationKind::AgentStop,
            dux_core::operations::OperationPolicy {
                unknown_after: Duration::from_secs(60),
                retention: Duration::from_secs(60),
            },
            Instant::now(),
        );
        let _ = e.send(WireStatus::keyed("notes", "busy", "Fetching\u{2026}"));
        assert_eq!(snap_rx.borrow().len(), 1, "busy must be in the snapshot");
        assert_eq!(
            e.operations.view("notes", Instant::now()).unwrap().state,
            dux_core::operations::OperationState::Running,
            "a busy is not an outcome"
        );

        e.clear("notes".to_string());

        // An operation that ends with nothing to say ends on its clear.
        let record = e.operations.view("notes", Instant::now()).unwrap();
        assert_eq!(
            record.state,
            dux_core::operations::OperationState::Succeeded
        );
        assert_eq!(record.message, "");

        assert!(
            snap_rx.borrow().is_empty(),
            "an explicit clear must drop the keyed entry"
        );
        assert_eq!(
            crx.try_recv().ok(),
            Some(Some("notes".to_string())),
            "the cleared key must be broadcast for the StatusCleared frame"
        );
    }

    /// A clear however deep in a group of reactions withdraws its key from
    /// browsers, whether the terminal UI drained the reaction or this layer did.
    #[test]
    fn a_clear_nested_in_reactions_withdraws_its_key_from_browsers() {
        for routing in [FollowupRouting::ByOrigin, FollowupRouting::RunEverything] {
            let (_tmp, paths) = temp_paths();
            let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
            let (handle, ends) = build_actor_channels(&engine);
            let mut clears = handle.subscribe_status_clears();
            let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
            let _ = svc
                .status
                .send(WireStatus::keyed("op-look", "busy", "Looking\u{2026}"));

            svc.fanout_reaction(
                &mut engine,
                &EventReaction::Multi(vec![
                    EventReaction::Nothing,
                    EventReaction::Multi(vec![EventReaction::ClearStatus("op-look".to_string())]),
                ]),
                routing,
            );

            assert!(
                handle.status_snapshot().is_empty(),
                "{routing:?}: {:?}",
                handle.status_snapshot()
            );
            assert_eq!(clears.try_recv().ok(), Some(Some("op-look".to_string())));
        }
    }

    /// An engine with project `p1` at the root and agent `s2` in a folder of its
    /// own under it, which a delete looks in for a mount.
    fn engine_with_an_agent_in_its_own_folder(paths: &DuxPaths) -> Engine {
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: paths.root.to_string_lossy().into_owned(),
                name: Some("p1".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .unwrap();
        let worktree = paths.root.join("s2");
        std::fs::create_dir_all(&worktree).unwrap();
        store
            .create_session(&sample_session(
                "s2",
                "p1",
                "s2",
                worktree.to_string_lossy().as_ref(),
            ))
            .unwrap();
        bootstrap_engine(paths).expect("engine")
    }

    /// A browser's delete of `s2`, answered by its look for a mount, whose busy
    /// is raised as the actor raises it: the look's key.
    fn browser_deletes_s2(engine: &mut Engine, svc: &mut EngineService) -> String {
        let outcome = engine
            .apply_wire(WireCommand::DeleteSession {
                branches: None,
                session_id: "s2".to_string(),
                delete_worktree: true,
                delete_branch: None,
                delete_folder: None,
            })
            .expect("the delete is applied");
        let busy = outcome.status.expect("the look's busy");
        assert!(
            busy.message
                .contains("Checking whether another filesystem is mounted"),
            "{busy:?}"
        );
        let key = busy.key.clone().expect("the look is keyed");
        let _ = svc.status.send(busy);
        key
    }

    /// The next worker event within ten seconds that `wanted` picks.
    fn next_worker_event(
        engine: &Engine,
        wanted: impl Fn(&dux_core::worker::WorkerEvent) -> bool,
    ) -> dux_core::worker::WorkerEvent {
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = engine
                .worker_rx
                .recv_timeout(left)
                .expect("the worker event arrives");
            if wanted(&event) {
                return event;
            }
        }
    }

    /// A browser's delete that finds no mount withdraws its look from browsers
    /// when the terminal UI drains the answer, as it does serving in its
    /// background.
    #[test]
    fn a_look_that_finds_no_mount_is_withdrawn_when_the_terminal_ui_drains_it() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut clears = handle.subscribe_status_clears();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let key = browser_deletes_s2(&mut engine, &mut svc);

        let event = next_worker_event(&engine, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::WorktreeMountsChecked { .. }
            )
        });
        let reaction = engine.process_worker_event(event);
        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);

        assert!(
            !handle
                .status_snapshot()
                .iter()
                .any(|status| status.key.as_deref() == Some(key.as_str())),
            "{:?}",
            handle.status_snapshot()
        );
        let mut cleared = Vec::new();
        while let Ok(k) = clears.try_recv() {
            cleared.push(k);
        }
        assert!(cleared.contains(&Some(key.clone())), "{cleared:?}");
    }

    /// A browser's delete that passes its look reaches browsers as one delete
    /// busy and one ending under its key, with the terminal UI draining every
    /// worker event: the web layer starts one delete per look, because the
    /// look's answer is consumed the first time it is processed.
    #[test]
    fn a_looked_delete_reaches_browsers_as_one_busy_and_one_ending() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let look = browser_deletes_s2(&mut engine, &mut svc);

        let mut seen = Vec::new();
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        let delete_key = loop {
            assert!(
                Instant::now() < deadline,
                "the delete never ended: {seen:?}"
            );
            if let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(50))
            {
                let reaction = engine.process_worker_event(event);
                svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);
            }
            for removal in engine.reap_terminating_ptys().removals {
                let _ = engine.dispatch_deferred_worktree_removal(removal);
            }
            while let Ok(status) = statuses.try_recv() {
                seen.push(status);
            }
            let ended = seen.iter().find(|status| {
                status.tone != "busy"
                    && status.key.is_some()
                    && status.key.as_deref() != Some(&look)
            });
            if let Some(ended) = ended {
                break ended.key.clone().unwrap();
            }
        };
        // A late duplicate would arrive with the events still queued.
        while let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(200))
        {
            let reaction = engine.process_worker_event(event);
            svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);
        }
        while let Ok(status) = statuses.try_recv() {
            seen.push(status);
        }

        let delete: Vec<_> = seen
            .iter()
            .filter(|status| status.key.as_deref() != Some(look.as_str()))
            .collect();
        assert_eq!(delete.len(), 2, "{delete:?}");
        assert_eq!(delete[0].tone, "busy", "{delete:?}");
        assert_eq!(delete[0].key.as_deref(), Some(delete_key.as_str()));
        assert_ne!(delete[1].tone, "busy", "{delete:?}");
        assert_eq!(delete[1].key.as_deref(), Some(delete_key.as_str()));
    }

    /// A browser's delete that passes its look tells only the browser that asked,
    /// as its look did: the delete starts while worker events are drained, when
    /// no request is running.
    #[test]
    fn a_looked_delete_tells_only_the_browser_that_asked() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let asker = StatusScope::Connection("browser-1".to_string());
        engine.current_origin = asker.clone();
        let look = browser_deletes_s2(&mut engine, &mut svc);
        engine.current_origin = StatusScope::All;

        let mut seen = Vec::new();
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while !seen.iter().any(|status: &WireStatus| {
            status.tone != "busy" && status.key.as_deref() != Some(look.as_str())
        }) {
            assert!(
                Instant::now() < deadline,
                "the delete never ended: {seen:?}"
            );
            if let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(50))
            {
                let reaction = engine.process_worker_event(event);
                svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);
            }
            for removal in engine.reap_terminating_ptys().removals {
                let _ = engine.dispatch_deferred_worktree_removal(removal);
            }
            while let Ok(status) = statuses.try_recv() {
                seen.push(status);
            }
        }

        let delete: Vec<_> = seen
            .iter()
            .filter(|status| status.key.as_deref() != Some(look.as_str()))
            .collect();
        assert_eq!(delete.len(), 2, "{delete:?}");
        for status in delete {
            assert_eq!(status.scope, asker, "{status:?}");
        }
    }

    /// A delete the terminal UI asked for is the terminal UI's to carry on when
    /// its look passes: this layer, handed the answer first, starts no delete
    /// of its own and tells browsers nothing, and leaves the agent for the
    /// terminal UI to name.
    #[test]
    fn a_terminal_ui_delete_past_its_look_is_not_carried_on_here() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let begun = engine
            .apply(dux_core::engine::Command::BeginDeleteSession {
                session_id: "s2".to_string(),
                delete_worktree: true,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .expect("the delete is applied");
        assert!(
            matches!(
                &begun,
                EventReaction::BeginDeleteSessionView(view)
                    if matches!(view.outcome, dux_core::engine::BeginDeleteSessionOutcome::Checking { .. })
            ),
            "{begun:?}"
        );

        let event = next_worker_event(&engine, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::WorktreeMountsChecked { .. }
            )
        });
        let reaction = engine.process_worker_event(event);
        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);

        let mut seen = Vec::new();
        while let Ok(status) = statuses.try_recv() {
            seen.push(status);
        }
        assert!(seen.is_empty(), "{seen:?}");
        assert!(
            engine.sessions.iter().any(|session| session.id == "s2"),
            "this layer carried the terminal UI's delete on"
        );
    }

    /// A browser's delete request that arrives while the terminal UI's own look
    /// is pending is answered as already in progress and leaves the delete the
    /// terminal UI's to carry on.
    #[test]
    fn a_second_delete_while_the_terminal_ui_looks_leaves_the_delete_with_it() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut statuses = handle.subscribe_status();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        engine
            .apply(dux_core::engine::Command::BeginDeleteSession {
                session_id: "s2".to_string(),
                delete_worktree: true,
                delete_branch: None,
                branches: None,
                delete_folder: None,
            })
            .expect("the delete is applied");
        let second = engine
            .apply_wire(WireCommand::DeleteSession {
                branches: None,
                session_id: "s2".to_string(),
                delete_worktree: true,
                delete_branch: None,
                delete_folder: None,
            })
            .expect("the second delete is answered");
        assert!(
            second.status.is_some_and(|status| status.tone != "busy"),
            "the second delete is not answered as already in progress"
        );

        let event = next_worker_event(&engine, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::WorktreeMountsChecked { .. }
            )
        });
        let reaction = engine.process_worker_event(event);
        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);

        let mut seen = Vec::new();
        while let Ok(status) = statuses.try_recv() {
            seen.push(status);
        }
        assert!(seen.is_empty(), "{seen:?}");
        assert!(
            engine.sessions.iter().any(|session| session.id == "s2"),
            "this layer carried the terminal UI's delete on"
        );
    }

    /// An agent whose own look is still pending when its project's removal
    /// settles it has that look withdrawn from browsers too.
    #[test]
    fn a_look_the_project_removal_settles_is_withdrawn_from_browsers() {
        let (_tmp, paths) = temp_paths();
        let mut engine = engine_with_an_agent_in_its_own_folder(&paths);
        let (handle, ends) = build_actor_channels(&engine);
        let mut clears = handle.subscribe_status_clears();
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let key = browser_deletes_s2(&mut engine, &mut svc);
        let started = engine
            .apply(dux_core::engine::Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("the removal starts");
        svc.fanout_reaction(&mut engine, &started, FollowupRouting::ByOrigin);

        let project_look = next_worker_event(&engine, |event| {
            matches!(
                event,
                dux_core::worker::WorkerEvent::WorktreeMountsChecked {
                    subject: dux_core::engine::MountCheckSubject::Project(_),
                    ..
                }
            )
        });
        let reaction = engine.process_worker_event(project_look);
        svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::ByOrigin);

        assert!(
            !engine.delete_is_looking_for_a_mount("s2"),
            "the project's look did not settle the agent's"
        );
        assert!(
            !handle
                .status_snapshot()
                .iter()
                .any(|status| status.key.as_deref() == Some(key.as_str())),
            "{:?}",
            handle.status_snapshot()
        );
        let mut cleared = Vec::new();
        while let Ok(k) = clears.try_recv() {
            cleared.push(k);
        }
        assert!(cleared.contains(&Some(key.clone())), "{cleared:?}");
    }

    #[test]
    fn emitter_expires_a_final_silently_so_no_one_s_toast_is_dismissed() {
        // Under `StatusRetention::Emit` a final leaves the snapshot on the fixed
        // replay window, and it leaves QUIETLY. No `StatusCleared` key is pushed,
        // because the frame that would produce dismisses the toast on every
        // screen showing it, including a `sticky` one whose entire purpose is to
        // wait for the user. On-screen lifetime is the browser's job
        // (`lib/statusToast.ts`); the server only decides what is replayable.
        let (tx, _rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, mut crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let mut e = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        // One keyed Info, one anonymous Info, and a sticky error that must not
        // be dismissed by anything the server does here.
        let _ = e.send(WireStatus::keyed("commit", "info", "Committed."));
        let _ = e.send(WireStatus::new("info", "Saved."));
        let _ = e.send(WireStatus::keyed("del", "error", "Worktree delete failed.").sticky());
        assert_eq!(snap_rx.borrow().len(), 3, "all replayable at first");

        e.tick(Instant::now() + FINAL_REPLAY_WINDOW + Duration::from_secs(1));

        assert!(
            snap_rx.borrow().is_empty(),
            "every final must stop being replayable, got {:?}",
            snap_rx.borrow()
        );
        assert!(
            crx.try_recv().is_err(),
            "leaving the replay snapshot must dismiss nobody's toast"
        );
    }

    #[test]
    fn the_published_snapshot_always_matches_the_controller_and_is_never_spuriously_empty() {
        // Answers, deterministically: can a connection's connect-time replay
        // ever observe an EMPTY snapshot while an operation's status is open?
        //
        // No. The watch has no intermediate state (a `send` swaps the value
        // atomically and `borrow` returns a whole value), and the only empty
        // value ever published is the channel's initial one. So after every
        // operation the published vec must equal `controller.snapshot()`
        // exactly, and must be non-empty whenever the controller holds anything.
        //
        // The ORDERING that makes this matter is in `send`: the snapshot is
        // written BEFORE the live broadcast. So any observer that has seen a
        // status frame is guaranteed that a replay taken afterwards contains it,
        // and an observer keyed off something even later (a REST response) is
        // guaranteed it all the more.
        let (mut e, snap_rx) = make_emitter();
        let check =
            |snap_rx: &watch::Receiver<Vec<KeyedWireStatus>>, e: &StatusEmitter, at: &str| {
                let published = snap_rx.borrow().clone();
                let truth = e.controller.snapshot();
                assert_eq!(
                    published, truth,
                    "published snapshot diverged from the controller at {at}"
                );
                if !truth.is_empty() {
                    assert!(
                        !published.is_empty(),
                        "published an EMPTY snapshot while {} status(es) were open at {at}",
                        truth.len()
                    );
                }
            };

        let _ = e.send(WireStatus::keyed("pull", "busy", "Pulling\u{2026}"));
        check(&snap_rx, &e, "after a busy");
        let _ = e.send(WireStatus::keyed("pull", "info", "Pulled."));
        check(&snap_rx, &e, "after the final that replaces it");
        let _ = e.send(WireStatus::keyed("push", "busy", "Pushing\u{2026}"));
        check(&snap_rx, &e, "after a second operation opens");
        let _ = e.send(WireStatus::new("info", "Saved."));
        check(&snap_rx, &e, "after an unkeyed final");
        e.clear("push".to_string());
        check(&snap_rx, &e, "after an explicit clear");
        e.tick(Instant::now());
        check(&snap_rx, &e, "after an idle tick");
        e.tick(Instant::now() + FINAL_REPLAY_WINDOW + Duration::from_secs(1));
        check(&snap_rx, &e, "after the purge tick");
        assert!(
            snap_rx.borrow().is_empty(),
            "and once everything has aged out, empty is the CORRECT answer"
        );
    }

    #[test]
    fn emitter_clear_cannot_dismiss_a_sticky_toast() {
        // The web half of the sticky guard, at the layer that actually emits the
        // frame. A `status_cleared` is what dismisses a toast in the browser, so
        // if a clear could fire on a sticky key the whole feature would be
        // decorative: a clear names nothing but a key, and every engine-raised
        // final is keyed.
        let (tx, _rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, mut crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let mut e = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        let _ = e.send(WireStatus::keyed("del", "error", "Worktree delete failed.").sticky());
        assert_eq!(snap_rx.borrow().len(), 1);

        e.clear("del".to_string());

        assert_eq!(
            snap_rx.borrow().len(),
            1,
            "a sticky status must survive a clear"
        );
        assert!(
            crx.try_recv().is_err(),
            "and NO status_cleared frame may go out, or the browser dismisses it"
        );

        // The control: an ordinary final on another key still clears normally.
        let _ = e.send(WireStatus::keyed("push", "error", "Push failed."));
        e.clear("push".to_string());
        assert_eq!(
            crx.try_recv().ok(),
            Some(Some("push".to_string())),
            "a non-sticky final must still be dismissible"
        );
    }

    #[test]
    fn emitter_clear_is_a_no_op_when_a_newer_status_replaced_the_key() {
        // A commit-msg clear must not dismiss a concurrent same-key
        // generate's busy. The emitter stores the generation from the busy it
        // emitted and guards the clear with it; once a newer status (a fresh
        // generate) replaces the key, the stale clear becomes a no-op.
        let (mut e, snap_rx) = make_emitter();
        let key = "commit-msg:s1";

        // First generate sets the busy and remembers its generation.
        let _ = e.send(WireStatus::keyed(key, "busy", "Generating\u{2026}"));
        let stale_generation = *e.generations.get(key).expect("busy stored a generation");

        // A concurrent second generate replaces the key with a newer generation.
        let _ = e.send(WireStatus::keyed(key, "busy", "Generating again\u{2026}"));
        assert_ne!(
            *e.generations.get(key).unwrap(),
            stale_generation,
            "the replacement must bump the generation"
        );

        // Simulate the FIRST generate's clear arriving late by restoring the
        // stale generation it captured, then clearing.
        e.generations.insert(key.to_string(), stale_generation);
        e.clear(key.to_string());

        // The newer busy must still be present: the stale clear was a no-op.
        let snap = snap_rx.borrow().clone();
        assert_eq!(
            snap.len(),
            1,
            "the concurrent generate's busy must survive a stale clear"
        );
        assert_eq!(snap[0].key.as_deref(), Some(key));
        assert_eq!(snap[0].tone, "busy");
    }

    /// A busy upgraded to the "left busy" warning was re-stamped with a new
    /// generation, so the operation's own clear must still take it down.
    #[test]
    fn emitter_clear_dismisses_a_busy_upgraded_past_its_timeout() {
        let (mut e, snap_rx) = make_emitter();
        let key = "push";
        let _ = e.send(WireStatus::keyed(key, "busy", "Pushing\u{2026}"));
        assert_eq!(snap_rx.borrow()[0].tone, "busy");

        // The busy outlives LAUNCH_TIMEOUT and becomes the "left busy" warning.
        e.tick(Instant::now() + LAUNCH_TIMEOUT + Duration::from_secs(1));
        let snap = snap_rx.borrow().clone();
        assert_eq!(snap.len(), 1, "{snap:?}");
        assert_eq!(snap[0].tone, "warning", "the busy is upgraded: {snap:?}");

        // The operation now ends with nothing to say, so the warning goes.
        assert!(
            e.clear(key.to_string()),
            "the operation's clear must take it down"
        );
        assert!(
            snap_rx.borrow().is_empty(),
            "the upgraded warning must not outlive the operation: {:?}",
            snap_rx.borrow()
        );
    }

    #[test]
    fn emitter_tick_rebroadcasts_a_busy_whose_operation_is_still_running() {
        // The spinner survives past the busy timeout AND is re-sent on the wire.
        // The re-send is the load-bearing half: the browser holds its own leak
        // guard on every spinner, and another frame on the key is the only thing
        // that re-arms it. Keeping the entry alive here while saying nothing
        // would just move the silent disappearance into the browser.
        let (tx, mut rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, _crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        // The engine registered the create op when it started the clone.
        let live = dux_core::statusline::LiveStatusKeys::default();
        live.register("create-1");
        let mut e = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals().with_live_keys(live.clone()),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        let _ = e.send(WireStatus::keyed("create-1", "busy", "Pulling\u{2026}"));
        let _ = rx.try_recv();

        let past_timeout = Instant::now() + LAUNCH_TIMEOUT + Duration::from_secs(1);
        e.tick(past_timeout);

        let snap = snap_rx.borrow().clone();
        assert_eq!(snap.len(), 1, "{snap:?}");
        assert_eq!(
            snap[0].tone, "busy",
            "a running operation keeps its spinner: {snap:?}"
        );
        let refreshed = rx.try_recv().expect("the busy must be re-broadcast");
        assert_eq!(refreshed.tone, "busy");
        assert_eq!(refreshed.key.as_deref(), Some("create-1"));
        assert_eq!(refreshed.message, "Pulling\u{2026}");

        // And once the operation is gone, the leak guard still fires.
        live.retire("create-1");
        e.tick(past_timeout + LAUNCH_TIMEOUT * 2);
        assert_eq!(snap_rx.borrow()[0].tone, "warning");
    }

    #[test]
    fn emitter_tick_upgrades_stale_busy_and_broadcasts_upgraded_wire_status() {
        // A Busy that outlives LAUNCH_TIMEOUT is upgraded to Warning and
        // broadcast live so the client sees the spinner stop. Both slots are
        // covered: a KEYED busy and the ANONYMOUS one, whose upgrade path is a
        // separate branch in `tick`.
        let (tx, mut rx) = broadcast::channel::<WireStatus>(16);
        let (clear_tx, _crx) = broadcast::channel::<Option<String>>(16);
        let (snap_tx, snap_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
        let mut e = StatusEmitter {
            tx,
            clear_tx,
            snapshot_tx: snap_tx,
            // One watcher: these tests are about the snapshot, not about the
            // hold-for-the-next-arrival rule, which needs an empty room.
            watchers: Arc::new(AtomicUsize::new(1)),
            controller: KeyedStatusController::emitting_finals(),
            operations: dux_core::operations::Operations::default(),
            attachments: dux_core::attachments::Attachments::default(),
            connections: ServingConnections::default(),
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        };
        // Drain the initial sends so `rx` only sees the upgrades.
        let _ = e.send(WireStatus::keyed("launch", "busy", "Launching\u{2026}"));
        let _ = e.send(WireStatus::new("busy", "Loading\u{2026}"));
        let _ = rx.try_recv();
        let _ = rx.try_recv();

        // Advance past LAUNCH_TIMEOUT.
        let timed_out = Instant::now() + LAUNCH_TIMEOUT + Duration::from_secs(1);
        e.tick(timed_out);

        // Both entries are now warnings, and both stay replayable: a tab that
        // dropped while the operation hung must reconnect to the timed-out
        // warning, not to an empty snapshot and a spinner nothing will stop.
        let snap = snap_rx.borrow().clone();
        assert_eq!(snap.len(), 2, "both upgrades remain replayable: {snap:?}");
        assert!(
            snap.iter().all(|s| s.tone == "warning"),
            "both must be warnings now: {snap:?}"
        );
        assert!(
            snap.iter().any(|s| s.key.is_none()),
            "the ANONYMOUS slot's upgrade must be there too: {snap:?}"
        );
        assert!(
            snap.iter().any(|s| s.key.as_deref() == Some("launch")),
            "and the keyed one: {snap:?}"
        );

        // Both must have been broadcast live, keyed and anonymous alike.
        let mut broadcast_keys = Vec::new();
        while let Ok(up) = rx.try_recv() {
            assert_eq!(up.tone, "warning");
            broadcast_keys.push(up.key);
        }
        assert!(
            broadcast_keys.contains(&Some("launch".to_string())),
            "keyed upgrade must be broadcast, got {broadcast_keys:?}"
        );
        assert!(
            broadcast_keys.contains(&None),
            "anonymous upgrade must be broadcast, got {broadcast_keys:?}"
        );

        // The window runs from the upgrade, so a later tick retires both.
        e.tick(timed_out + FINAL_REPLAY_WINDOW);
        assert!(
            snap_rx.borrow().is_empty(),
            "the timed-out warnings age out like any other final, got {:?}",
            snap_rx.borrow()
        );
    }

    #[test]
    fn restart_drift_is_false_for_identical_server_config() {
        let cfg = dux_core::config::ServerConfig::default();
        assert!(!server_restart_settings_changed(&cfg, &cfg.clone()));
    }

    #[test]
    fn restart_drift_detects_a_file_drop_cap_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.file_drop_max_bytes = prev.file_drop_max_bytes + 1;
        assert!(server_restart_settings_changed(&prev, &next));
        let mut next2 = prev.clone();
        next2.file_drop_max_concurrency = prev.file_drop_max_concurrency + 1;
        assert!(server_restart_settings_changed(&prev, &next2));
    }

    #[test]
    fn restart_drift_detects_port_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.port += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_never_names_the_tailscale_mode() {
        // The mode is a LIVE switch: the reload arm hands a changed value to the
        // serve's mode control, which moves the watcher, the leg and the Host
        // guard. Telling that user to restart would be false.
        let prev = dux_core::config::ServerConfig::default();
        for mode in ["yes", "no", " AUTO ", "Auto"] {
            let mut next = prev.clone();
            next.tailscale = mode.to_string();
            assert!(
                !server_restart_settings_changed(&prev, &next),
                "changing tailscale from {} to {mode} is live and must not warn",
                prev.tailscale
            );
        }
    }

    #[test]
    fn restart_drift_ignores_a_tailscale_value_that_means_the_same_mode() {
        // The value is trimmed and matched case-insensitively, so " AUTO " is the
        // mode the server is already running under. Telling that user to restart
        // would be a warning about nothing.
        let prev = dux_core::config::ServerConfig::default();
        for same in [" auto", "Auto", "AUTO ", "\tauto\t"] {
            let mut next = prev.clone();
            next.tailscale = same.to_string();
            assert!(
                !server_restart_settings_changed(&prev, &next),
                "{same:?} is the same mode as {:?} and must not warn",
                prev.tailscale
            );
        }
    }

    /// Every `[server.auth]` setting applies to the running server on a
    /// reload: the live limits adopt it and no restart is asked for. The
    /// password-check bounds included: the gate reads them per attempt.
    #[test]
    fn every_server_auth_setting_applies_on_reload_with_no_restart() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.auth = dux_core::config::ServerAuthConfig {
            password_hash: dux_core::auth::hash_password(&dux_core::auth::Password::new(
                "orbit velvet quarry lantern cobalt".to_string(),
            ))
            .unwrap(),
            require: dux_core::config::AuthRequire::Everywhere,
            minimum_password_length: 20,
            minimum_password_score: 3,
            max_failed_logins: 9,
            blocked_addresses: vec!["198.51.100.0/24".to_string()],
            session_idle_seconds: 120,
            cli_token_idle_days: 7,
            disable_no_auth_warning: true,
            cookie_secure: dux_core::config::CookieSecure::Always,
            max_concurrent_password_checks: 4,
            password_check_queue: 16,
            max_password_bytes: 2048,
            failed_login_window_seconds: 60,
            failed_login_delay_seconds: 2,
            failed_login_max_delay_seconds: 60,
            max_failed_logins_per_minute: 10,
            max_tracked_addresses: 50,
            max_blocked_addresses: 20,
        };
        for surface in [
            ServeSurface::DuxServer,
            ServeSurface::Flip,
            ServeSurface::Background,
        ] {
            assert_eq!(server_restart_warning_copy(&prev, &next, surface), None);
        }
        let limits = LiveServerLimits::default();
        limits.store_from(&next, None);
        assert_eq!(limits.auth().snapshot().config, next.auth);
    }

    #[test]
    fn restart_drift_detects_host_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.host = "0.0.0.0".to_string();
        assert!(server_restart_settings_changed(&prev, &next));
    }

    /// The control socket is bound once per process, so a new path waits for
    /// the next start of dux itself, whichever way it serves.
    #[test]
    fn a_control_socket_change_says_it_applies_the_next_time_dux_starts() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.control_socket = "/run/user/1000/dux.sock".to_string();
        for surface in [
            ServeSurface::DuxServer,
            ServeSurface::Flip,
            ServeSurface::Background,
        ] {
            let copy = server_restart_warning_copy(&prev, &next, surface).expect("a warning");
            assert!(copy.contains("control_socket"), "{copy}");
            assert!(copy.contains("next time dux starts"), "{copy}");
            assert!(
                !copy.contains("stopping and starting"),
                "restarting a server does not rebind the socket: {copy}"
            );
        }
    }

    #[test]
    fn a_change_to_a_setting_read_when_serving_starts_says_it_applies_then() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.qr_codes = false;
        let copy =
            server_restart_warning_copy(&prev, &next, ServeSurface::DuxServer).expect("a warning");
        assert!(copy.contains("qr_codes"), "{copy}");
        assert!(copy.contains("dux server"), "{copy}");
        assert!(copy.contains("start-web-server"), "{copy}");
        assert!(
            !copy.contains("color"),
            "only the setting that changed is named: {copy}"
        );
        assert_eq!(
            server_restart_warning_copy(&prev, &next, ServeSurface::Background),
            None,
            "the background server never draws QR codes, so it has nothing to say"
        );

        // The server log is opened when a serve starts, in every way of serving.
        let log_path: fn(&mut dux_core::config::ServerConfig) = |c| c.log_path = "x.log".into();
        let changes = [
            ("log_path", log_path),
            ("log_max_bytes", |c| c.log_max_bytes += 1),
            ("log_keep", |c| c.log_keep += 1),
            ("log_compress", |c| c.log_compress = !c.log_compress),
        ];
        for (setting, change) in changes {
            let mut next = prev.clone();
            change(&mut next);
            assert!(server_restart_settings_changed(&prev, &next), "{setting}");
            for surface in [
                ServeSurface::DuxServer,
                ServeSurface::Flip,
                ServeSurface::Background,
            ] {
                let copy = server_restart_warning_copy(&prev, &next, surface).expect("a warning");
                assert!(copy.contains(setting), "{setting} on {surface:?}: {copy}");
                assert!(copy.contains("server.log"), "{copy}");
            }
        }
    }

    #[test]
    fn restart_drift_ignores_allowed_hosts_because_a_reload_applies_it() {
        // The Host guard reads the list from the live limits a reload rewrites,
        // so a restart warning here would send the user to restart for nothing.
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.allowed_hosts.push("box.tailnet.ts.net".to_string());
        assert!(!server_restart_settings_changed(&prev, &next));
        assert_eq!(
            server_restart_warning_copy(&prev, &next, ServeSurface::DuxServer),
            None
        );
        assert_eq!(
            server_restart_warning_copy(&prev, &next, ServeSurface::Background),
            None
        );
    }

    #[test]
    fn restart_drift_detects_max_websocket_events_connections_change() {
        // Each per-class connection-cap semaphore is built once at startup, so
        // changing a cap must surface as a restart-needed warning like the other
        // startup-bound settings, not be silently swallowed by a live reload.
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.max_websocket_events_connections += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_max_websocket_agent_connections_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.max_websocket_agent_connections += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_max_websocket_terminal_connections_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.max_websocket_terminal_connections += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_max_websocket_tab_connections_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.max_websocket_tab_connections += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_max_websocket_tabs_per_agent_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.max_websocket_tabs_per_agent += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_tree_list_max_concurrency_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.tree_list_max_concurrency += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_release_notes_max_concurrency_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.release_notes_max_concurrency += 1;
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn restart_drift_detects_color_change() {
        // The console is built once, before the engine moves into the actor
        // thread, so a reloaded `color` reaches nothing until a restart.
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.color = "never".to_string();
        assert!(server_restart_settings_changed(&prev, &next));
    }

    #[test]
    fn the_restart_warning_names_dux_server_for_a_console_only_change() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.color = "never".to_string();

        let copy =
            server_restart_warning_copy(&prev, &next, ServeSurface::DuxServer).expect("a warning");
        assert!(
            copy.contains("dux server"),
            "the console is built by that process alone: {copy}"
        );
        // The command is a chip on the web and quoted on the status line,
        // never between backticks, which neither renders.
        assert!(!copy.contains('`'), "{copy}");
        assert!(copy.contains("\"dux server\""), "{copy}");
        let names: Vec<&str> = copy
            .segments()
            .expect("built from parts")
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.as_str()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, ["dux server", "dux server"], "{copy}");
        assert!(
            !copy.contains("listener binds"),
            "nothing bound moved, so the bind sentence must stay away: {copy}"
        );
    }

    #[test]
    fn the_restart_warning_carries_both_sentences_when_both_sets_moved() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.color = "never".to_string();
        next.port += 1;

        let copy =
            server_restart_warning_copy(&prev, &next, ServeSurface::DuxServer).expect("a warning");
        assert!(copy.contains("listener binds"), "{copy}");
        assert!(copy.contains("dux server"), "{copy}");
    }

    #[test]
    fn the_restart_warning_names_each_bind_setting_and_adds_the_background_remedy_only_for_them() {
        type Change = fn(&mut dux_core::config::ServerConfig);
        let prev = dux_core::config::ServerConfig::default();
        let rows: [(&str, Change); 11] = [
            ("host", |c| c.host = "0.0.0.0".into()),
            ("port", |c| c.port += 1),
            ("max_websocket_events_connections", |c| {
                c.max_websocket_events_connections += 1;
            }),
            ("max_websocket_agent_connections", |c| {
                c.max_websocket_agent_connections += 1;
            }),
            ("max_websocket_terminal_connections", |c| {
                c.max_websocket_terminal_connections += 1;
            }),
            ("max_websocket_tab_connections", |c| {
                c.max_websocket_tab_connections += 1;
            }),
            ("max_websocket_tabs_per_agent", |c| {
                c.max_websocket_tabs_per_agent += 1;
            }),
            ("file_drop_max_bytes", |c| c.file_drop_max_bytes += 1),
            ("file_drop_max_concurrency", |c| {
                c.file_drop_max_concurrency += 1;
            }),
            ("tree_list_max_concurrency", |c| {
                c.tree_list_max_concurrency += 1;
            }),
            ("release_notes_max_concurrency", |c| {
                c.release_notes_max_concurrency += 1;
            }),
        ];
        for (setting, change) in rows {
            let mut next = prev.clone();
            change(&mut next);
            for surface in [
                ServeSurface::DuxServer,
                ServeSurface::Flip,
                ServeSurface::Background,
            ] {
                let copy = server_restart_warning_copy(&prev, &next, surface).expect("a warning");
                assert!(
                    copy.contains(&format!("({setting})")),
                    "{setting} on {surface:?}: {copy}"
                );
            }
        }
        // Two moved settings are both named, in the order the file lists them.
        let mut two = prev.clone();
        two.port += 1;
        two.host = "0.0.0.0".into();
        let copy = server_restart_warning_copy(&prev, &two, ServeSurface::DuxServer).unwrap();
        assert!(copy.contains("(host, port)"), "{copy}");

        let mut bind = prev.clone();
        bind.port += 1;
        let mut console = prev.clone();
        console.color = "never".to_string();

        let bind_copy =
            server_restart_warning_copy(&prev, &bind, ServeSurface::Background).expect("a warning");
        assert!(bind_copy.contains("stopping and starting"), "{bind_copy}");
        let console_copy = server_restart_warning_copy(&prev, &console, ServeSurface::Background)
            .expect("a warning");
        assert!(
            !console_copy.contains("stopping and starting"),
            "the background server has no console to rebuild: {console_copy}"
        );
    }

    /// The flip's log viewer is sized once, when the flip starts, so a reload
    /// that changes `log_viewer_lines` while the flip serves owes the usual
    /// warning; `dux server` and the background server have no viewer to warn
    /// about.
    #[test]
    fn a_log_viewer_lines_change_is_a_restart_warning_in_the_flip_alone() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.log_viewer_lines = prev.log_viewer_lines + 1;
        assert!(server_restart_settings_changed(&prev, &next));

        let copy = server_restart_warning_copy(&prev, &next, ServeSurface::Flip)
            .expect("the flip owes a warning");
        assert!(copy.contains("log_viewer_lines"), "{copy}");
        assert!(copy.contains("start-web-server"), "{copy}");
        assert!(server_restart_warning_copy(&prev, &next, ServeSurface::DuxServer).is_none());
        assert!(server_restart_warning_copy(&prev, &next, ServeSurface::Background).is_none());
    }

    #[test]
    fn the_restart_warning_is_absent_when_nothing_startup_bound_moved() {
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.access_log = !prev.access_log;
        assert!(server_restart_warning_copy(&prev, &next, ServeSurface::Background).is_none());
    }

    #[test]
    fn restart_drift_ignores_the_two_settings_a_reload_applies() {
        // `access_log` and `search_index_max_files` are read live off the shared
        // limits, so warning about them would tell the user to restart for a
        // change that has already taken effect.
        let prev = dux_core::config::ServerConfig::default();
        let mut next = prev.clone();
        next.access_log = !prev.access_log;
        next.search_index_max_files = prev.search_index_max_files + 1;
        assert!(!server_restart_settings_changed(&prev, &next));
    }

    // -----------------------------------------------------------------------
    // Change-gated spine check + self-healing backstop
    //
    // These drive the gating logic (`SpineCheck`, `poll_streaming_transitions`)
    // directly rather than through the async actor thread, so they are
    // deterministic, allocation-free of real sleeps where it matters, and
    // immune to the parallel-test races a shared global call counter would have
    // suffered. `SpineCheck::fp_call_count` (a cfg(test) field) is the seam: it
    // counts how many times the gate actually ran the fingerprint serialize (the
    // serialize), so "the serialize was skipped" is a positive assertion, not an
    // inference from "no event fired".
    // -----------------------------------------------------------------------

    fn seed_session(paths: &DuxPaths, id: &str) {
        let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .create_session(&sample_session(
                id,
                "p1",
                "feat",
                paths.root.to_string_lossy().as_ref(),
            ))
            .unwrap();
    }

    // -----------------------------------------------------------------------
    // Terminals are one flat, owner-tagged collection; these pin that a
    // terminal change moves the coarse fingerprint of its OWNER's half. Without
    // that, a terminal's label, foreground command, working flag or drag order
    // could change with no coarse event firing at all, and no client would ever
    // refetch.
    // -----------------------------------------------------------------------

    fn empty_spine() -> dux_core::viewmodel::SpineView {
        dux_core::viewmodel::SpineView {
            projects: Vec::new(),
            sessions: Vec::new(),
            terminals: Vec::new(),
            closing_terminals: Vec::new(),
            sidebar: dux_core::sidebar::build_sidebar(
                &[],
                &[],
                &std::collections::HashSet::new(),
                0,
            ),
        }
    }

    fn sample_terminal_view(
        id: &str,
        owner: dux_core::viewmodel::TerminalOwnerView,
    ) -> dux_core::viewmodel::TerminalView {
        dux_core::viewmodel::TerminalView {
            id: id.to_string(),
            owner,
            input_owner: None,
            input_owner_device: None,
            label: "Terminal 1".to_string(),
            has_output: false,
            working: false,
            typing: false,
            foreground_cmd: None,
            sort_order: 1,
            list_after: None,
            row: None,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn a_session_terminal_moves_only_the_sessions_fingerprint() {
        let before = empty_spine();
        let mut after = empty_spine();
        after.terminals.push(sample_terminal_view(
            "term-1",
            dux_core::viewmodel::TerminalOwnerView::Session {
                session_id: "s1".to_string(),
            },
        ));

        let (projects_before, sessions_before) = fingerprint_halves(&before);
        let (projects_after, sessions_after) = fingerprint_halves(&after);
        assert_ne!(
            sessions_before, sessions_after,
            "a session-owned terminal must still fire sessions.changed"
        );
        assert_eq!(
            projects_before, projects_after,
            "and must not spuriously fire projects.changed"
        );
    }

    #[test]
    fn a_project_terminal_moves_only_the_projects_fingerprint() {
        let before = empty_spine();
        let mut after = empty_spine();
        after.terminals.push(sample_terminal_view(
            "term-1",
            dux_core::viewmodel::TerminalOwnerView::Project {
                project_id: "p1".to_string(),
            },
        ));

        let (projects_before, sessions_before) = fingerprint_halves(&before);
        let (projects_after, sessions_after) = fingerprint_halves(&after);
        assert_ne!(
            projects_before, projects_after,
            "a project terminal must still fire projects.changed"
        );
        assert_eq!(
            sessions_before, sessions_after,
            "and must not spuriously fire sessions.changed"
        );
    }

    #[test]
    fn a_standalone_terminal_fires_a_coarse_change_rather_than_none() {
        // The silent half of a new owner kind: it rides in NEITHER of the two
        // nested containers, so leaving it out of both halves would mean a
        // standalone terminal appearing, changing its command, or being dragged
        // fires no event at all and no browser ever refetches. What it fires
        // matters less than THAT it fires; it goes with the sessions half.
        let before = empty_spine();
        let mut after = empty_spine();
        after.terminals.push(sample_terminal_view(
            "term-1",
            dux_core::viewmodel::TerminalOwnerView::Standalone {
                cwd_label: "~/code".to_string(),
            },
        ));

        let (projects_before, sessions_before) = fingerprint_halves(&before);
        let (projects_after, sessions_after) = fingerprint_halves(&after);
        assert_ne!(
            sessions_before, sessions_after,
            "a standalone terminal must fire a coarse change, not silence"
        );
        assert_eq!(projects_before, projects_after);

        // And a FIELD change on a live one, which is the case a mere "does it
        // appear" test would pass while the browser showed stale information.
        let mut changed = after.clone();
        changed.terminals[0].foreground_cmd = Some("vim".to_string());
        let (_, sessions_changed) = fingerprint_halves(&changed);
        assert_ne!(sessions_after, sessions_changed);
    }

    #[test]
    fn a_terminal_field_change_still_moves_its_owners_fingerprint() {
        // The subtler half: not just appearing, but CHANGING. A foreground
        // command arriving on a live terminal has to reach the client.
        let mut before = empty_spine();
        before.terminals.push(sample_terminal_view(
            "term-1",
            dux_core::viewmodel::TerminalOwnerView::Session {
                session_id: "s1".to_string(),
            },
        ));
        let mut after = before.clone();
        after.terminals[0].foreground_cmd = Some("vim".to_string());

        let (projects_before, sessions_before) = fingerprint_halves(&before);
        let (projects_after, sessions_after) = fingerprint_halves(&after);
        assert_ne!(sessions_before, sessions_after);
        assert_eq!(projects_before, projects_after);
    }

    #[test]
    fn idle_ticks_do_not_serialize_the_spine() {
        // With no command, worker event, or streaming transition bumping the
        // versions, and before the backstop interval, the gate must NEVER call
        // the fingerprint serialize, proving idle ticks cost zero serialization.
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (tx, _rx) = broadcast::channel::<SpineChange>(64);
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);

        // Run every spine-check interval that fits before the backstop would fire.
        let intervals_before_backstop =
            (SPINE_BACKSTOP_TICK_INTERVAL / SPINE_CHECK_TICK_INTERVAL) - 1;
        for _ in 0..intervals_before_backstop {
            check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        }
        assert_eq!(
            check.fp_call_count, 0,
            "idle ticks must not serialize the spine"
        );
    }

    #[test]
    fn backstop_emits_a_change_that_bypassed_the_version() {
        // A spine mutation that did NOT bump the version (the seam for any future
        // loop mutator added without a bump) must still be detected and emitted
        // once the slow self-healing backstop fires.
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let (tx, mut rx) = broadcast::channel::<SpineChange>(64);
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);

        // Mutate the sessions spine WITHOUT touching the version counters.
        for s in &mut engine.sessions {
            if s.id == "s1" {
                s.title = Some("renamed-out-of-band".to_string());
            }
        }

        // Drive exactly up to the backstop interval. The version never changed,
        // so the only thing that can run the compare is the backstop.
        let intervals_to_backstop = SPINE_BACKSTOP_TICK_INTERVAL / SPINE_CHECK_TICK_INTERVAL;
        for _ in 0..intervals_to_backstop {
            check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        }
        assert!(
            check.fp_call_count >= 1,
            "the backstop must run the fingerprint compare even with no version bump"
        );

        let mut saw_sessions = false;
        while let Ok(c) = rx.try_recv() {
            if c == SpineChange::Sessions {
                saw_sessions = true;
            }
        }
        assert!(
            saw_sessions,
            "the backstop must emit the change that bypassed the version"
        );
    }

    /// One session's read carries the driver of each of its terminals, the same
    /// stamp the workspace document puts on the same terminal.
    #[test]
    fn one_sessions_read_carries_the_driver_of_its_terminals() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        let client = dux_core::pty::PtyClient::spawn("cat", &[], &paths.root, 24, 80, 1000)
            .expect("a terminal");
        engine.companion_terminals.insert(
            "term-1".to_string(),
            dux_core::model::CompanionTerminal {
                owner: dux_core::model::TerminalOwner::Session("s1".to_string()),
                label: "dev server".to_string(),
                foreground_cmd: None,
                client,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        let owners = crate::pty_owners::PtySizeOwners::default();
        owners
            .claim("term-1", 42)
            .expect("an unowned pty is claimed");

        let terminals = session_with_terminals(&engine, &owners, "s1")
            .expect("the session")
            .terminals;
        assert_eq!(terminals.len(), 1, "the session's terminal: {terminals:?}");
        assert_eq!(
            terminals[0].input_owner.as_deref(),
            Some("42"),
            "one session's read must name the driver, as the spine does"
        );
    }

    /// The published-input-ownership chain, end to end at the loop level: a
    /// claim on an agent PTY moves the sessions fingerprint WITHOUT any engine
    /// version bump (ownership lives outside the engine, so the generation is
    /// the only signal), fires `sessions.changed`, and stamps the owning
    /// connection id into the served `/spine` JSON; the owner's disconnect
    /// release clears the field the same way. This is what lets a client that
    /// never attached to the PTY disable its agent-menu mutations while
    /// another device drives the agent.
    #[test]
    fn an_ownership_flip_publishes_the_owner_and_fires_sessions_changed() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (tx, mut rx) = broadcast::channel::<SpineChange>(64);
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);
        assert!(
            !check.doc.json.contains("input_owner"),
            "an unowned PTY must publish no owner at all (absent, not null)"
        );

        // Take-over: a connection claims the session-slot tab's PTY.
        let claimed = owners
            .claim(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                    .as_str(),
                42,
            )
            .expect("an unowned pty is claimed");
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert_eq!(
            rx.try_recv(),
            Ok(SpineChange::Sessions),
            "an ownership claim must fire sessions.changed with no engine version bump"
        );
        assert!(
            check.doc.json.contains(r#""input_owner":"42""#),
            "the served spine must carry the owning connection id: {}",
            check.doc.json
        );
        // The same epoch the claim's `pty.owner` and the next handshake carry, so
        // a browser can order this document against both.
        assert!(
            check
                .doc
                .json
                .contains(&format!(r#""owners_epoch":{claimed}"#)),
            "the served spine must be stamped with the claim's epoch: {}",
            check.doc.json
        );

        // Steady state: the owner typing away bumps nothing, so further checks
        // must not churn (no event, no re-serialize).
        let serializes_after_claim = check.fp_call_count;
        assert!(
            owners
                .may_write(
                    engine
                        .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                        .as_str(),
                    42,
                    None,
                    || {}
                )
                .allowed
        );
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert_eq!(
            check.fp_call_count, serializes_after_claim,
            "unchanged ownership must not even re-run the fingerprint compare"
        );
        assert!(rx.try_recv().is_err(), "and must emit no event");

        // The owner lets go and claims again between two checks. The owners read
        // the same, but a document still stamped with the first claim would be
        // older than the second claim's `pty.owner` and ignored while true.
        let slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
            .to_string();
        owners.release(&slot, 42).expect("the owner is released");
        let reclaimed = owners.claim(&slot, 42).expect("the free pty is claimed");
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert!(
            check
                .doc
                .json
                .contains(&format!(r#""owners_epoch":{reclaimed}"#)),
            "an unchanged owner is restamped with the newer epoch: {}",
            check.doc.json
        );
        assert!(rx.try_recv().is_err(), "and no half changed, so no event");

        // The owner disconnects: the release must clear the published field so
        // a crashed device never leaves the agent permanently owned.
        let released = owners
            .release(
                engine
                    .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                    .as_str(),
                42,
            )
            .expect("the owner is released");
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert_eq!(
            rx.try_recv(),
            Ok(SpineChange::Sessions),
            "a disconnect release must fire sessions.changed"
        );
        assert!(
            !check.doc.json.contains("input_owner"),
            "and the served spine must drop the owner field"
        );
        assert!(
            check
                .doc
                .json
                .contains(&format!(r#""owners_epoch":{released}"#)),
            "and be stamped with the release's epoch: {}",
            check.doc.json
        );
    }

    /// The revision moves when the document does, and only then. A client
    /// discards a pushed document whose revision it has already applied, so a
    /// revision that failed to move on a real change would strand every tab on
    /// stale data, and one that moved without a change would make the dedup
    /// worthless.
    #[test]
    fn the_workspace_revision_moves_once_per_real_change() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (tx, _rx) = broadcast::channel::<SpineChange>(64);
        let (workspace_tx, mut workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);

        let seed = workspace_rx
            .borrow_and_update()
            .clone()
            .expect("the seed document must be published at construction");
        assert_eq!(seed.rev, 1, "revisions start at 1, leaving 0 for `unset`");
        assert!(
            seed.json.contains(r#""rev":1"#),
            "the revision must be embedded in the serialization itself: {}",
            seed.json
        );

        // A real change: an input-ownership claim moves the sessions half.
        owners.claim(
            engine
                .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s1"))
                .as_str(),
            42,
        );
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert!(
            workspace_rx.has_changed().unwrap(),
            "a changed document must be published"
        );
        let next = workspace_rx.borrow_and_update().clone().unwrap();
        assert_eq!(next.rev, seed.rev + 1, "one change, one revision");
        assert!(
            next.json.contains(r#""rev":2"#),
            "and the body agrees with the frame: {}",
            next.json
        );

        // Nothing changed since: the gate does not even re-run, so there is
        // nothing to publish and the revision must stand still.
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert!(
            !workspace_rx.has_changed().unwrap(),
            "an unchanged document must not be republished"
        );
        assert_eq!(check.doc.rev, next.rev);
    }

    /// The self-healing backstop runs the compare on a schedule, whether or not
    /// anything changed. When it finds nothing, it must publish nothing: every
    /// connected client would otherwise be handed the whole document twice a
    /// minute for no reason, which is the traffic the push exists to remove.
    #[test]
    fn an_unchanged_backstop_pass_publishes_nothing() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (tx, _rx) = broadcast::channel::<SpineChange>(64);
        let (workspace_tx, mut workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);
        let seed_rev = workspace_rx.borrow_and_update().clone().unwrap().rev;

        let intervals_to_backstop = SPINE_BACKSTOP_TICK_INTERVAL / SPINE_CHECK_TICK_INTERVAL;
        for _ in 0..intervals_to_backstop {
            check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        }
        assert!(
            check.fp_call_count >= 1,
            "the backstop must have run the compare, or this proves nothing"
        );
        assert!(
            !workspace_rx.has_changed().unwrap(),
            "a backstop pass that found no change must publish nothing"
        );
        assert_eq!(check.doc.rev, seed_rev, "and must not move the revision");
    }

    /// Ownership of a pty id that is not an agent tab (a companion terminal's,
    /// or a stale id) is deliberately NOT published: the overlay only stamps
    /// agent tabs. The generation still opens the gate, but the fingerprints
    /// come out identical, so no coarse event fires and the cache stays put.
    #[test]
    fn a_non_tab_claim_publishes_nothing_and_fires_no_event() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (tx, mut rx) = broadcast::channel::<SpineChange>(64);
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);

        owners.claim("term-9", 7);
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert!(
            rx.try_recv().is_err(),
            "a claim on a non-tab pty must not fire any coarse event"
        );
        assert!(!check.doc.json.contains("input_owner"));
    }

    /// A device drives a whole row, so a claim made through one of an agent's
    /// terminals stamps the agent's tabs too, a tab nobody has opened included,
    /// and leaves other agents alone.
    #[test]
    fn a_claim_through_an_agents_terminal_stamps_every_tab_of_its_row() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        seed_session(&paths, "s2");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        owners.join_row(
            "term-1",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
        );
        owners.claim("term-1", 7);

        let spine = owned_spine(&engine, &owners);
        let slot_owner = |sid: &str| {
            spine
                .sessions
                .iter()
                .find(|s| s.id == sid)
                .expect("session present")
                .tabs
                .first()
                .expect("a first tab")
                .input_owner
                .clone()
        };
        assert_eq!(slot_owner("s1"), Some("7".to_string()));
        assert_eq!(slot_owner("s2"), None);
    }

    /// A page with no socket of a driven row reads the driver's device from the
    /// document, on the agent's tabs and on its terminals alike.
    #[test]
    fn the_overlay_names_the_driving_device_beside_its_connection() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        owners.join_row(
            "term-1",
            dux_core::pty_owners::RowKey::Agent("s1".to_string()),
        );
        let claim = owners.may_write("term-1", 7, Some("Phone UA"), || {});
        assert!(claim.allowed, "the free row is claimed by its first writer");

        let spine = owned_spine(&engine, &owners);
        let tab = &spine.sessions[0].tabs[0];
        assert_eq!(tab.input_owner.as_deref(), Some("7"));
        assert_eq!(tab.input_owner_device.as_deref(), Some("Phone UA"));

        let mut terminals = vec![sample_terminal_view(
            "term-1",
            dux_core::viewmodel::TerminalOwnerView::Session {
                session_id: "s1".to_string(),
            },
        )];
        overlay_terminal_input_owners(&mut terminals, &owners.input_owner_records_snapshot().0);
        assert_eq!(terminals[0].input_owner_device.as_deref(), Some("Phone UA"));
    }

    /// A closing terminal names its row's driver, since a row whose every tab is
    /// closing has no open terminal to name it.
    #[test]
    fn the_overlay_names_the_driver_of_a_closing_terminals_row() {
        let owners = crate::pty_owners::PtySizeOwners::default();
        owners.join_row(
            "term-1",
            dux_core::pty_owners::RowKey::Terminal("trow-1".to_string()),
        );
        let claim = owners.may_write("term-1", 7, Some("Phone UA"), || {});
        assert!(claim.allowed, "the free row is claimed by its first writer");
        let mut closing = vec![dux_core::viewmodel::ClosingTerminalView {
            id: "term-2".to_string(),
            owner: dux_core::viewmodel::TerminalOwnerView::Standalone {
                cwd_label: "~".to_string(),
            },
            label: "Terminal 2".to_string(),
            sort_order: 0,
            created_at: String::new(),
            updated_at: String::new(),
            foreground_cmd: None,
            list_after: None,
            row: Some(dux_core::viewmodel::ClosingRowPlaceView {
                id: "trow-1".to_string(),
                open_tabs_before: 0,
                list_row: None,
            }),
            input_owner: None,
            input_owner_device: None,
        }];

        overlay_closing_terminal_input_owners(
            &mut closing,
            &owners.input_owner_records_snapshot().0,
        );

        assert_eq!(closing[0].input_owner.as_deref(), Some("7"));
        assert_eq!(closing[0].input_owner_device.as_deref(), Some("Phone UA"));
    }

    /// The overlay must iterate EVERY session's tabs, not merely find a first
    /// match: with two agents, claiming the second one's PTY must stamp that
    /// tab and only that tab. A regression narrowing the loop to the first
    /// session would pass the single-session tests above while letting a
    /// second agent driven elsewhere read as unowned.
    #[test]
    fn the_overlay_stamps_the_right_tab_across_multiple_sessions() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        seed_session(&paths, "s2");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let owners = crate::pty_owners::PtySizeOwners::default();
        let s2_slot = engine
            .slot_tab_id_of(dux_core::ids::SessionIdRef::new("s2"))
            .to_string();
        owners.claim(&s2_slot, 9);

        let spine = owned_spine(&engine, &owners);
        let owner_of = |sid: &str| {
            spine
                .sessions
                .iter()
                .find(|s| s.id == sid)
                .expect("session present")
                .tabs
                .iter()
                .find(|t| {
                    t.id == engine
                        .slot_tab_id_of(dux_core::ids::SessionIdRef::new(sid))
                        .as_str()
                })
                .expect("session-slot tab present")
                .input_owner
                .clone()
        };
        assert_eq!(
            owner_of("s2"),
            Some("9".to_string()),
            "the claimed session's slot tab must carry the owning connection id"
        );
        assert_eq!(
            owner_of("s1"),
            None,
            "and the unclaimed session must not be stamped"
        );
    }

    #[test]
    fn streaming_transition_triggers_a_check() {
        // The time-derived `working` flag cannot be observed by a mutation
        // counter, so a dedicated O(1) streaming counter tracks each agent's
        // `is_agent_streaming()` value and bumps on every transition. Back-date
        // pty_activity past AGENT_STREAMING_WINDOW (mirroring the engine's
        // hysteresis tests) to flip it deterministically with no real sleep.
        use dux_core::engine::AGENT_STREAMING_WINDOW;

        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");

        let mut prev_streaming: std::collections::HashMap<String, TabStatus> =
            std::collections::HashMap::new();
        let mut streaming_version = 0u64;

        // Fresh activity → streaming. First observation is a transition.
        engine
            .pty_activity
            .insert("s1".to_string(), std::time::Instant::now());
        poll_streaming_transitions(&engine, &mut prev_streaming, &mut streaming_version);
        let after_first = streaming_version;
        assert_eq!(
            after_first, 1,
            "first streaming observation bumps the counter"
        );

        // Still streaming → no transition, no bump.
        poll_streaming_transitions(&engine, &mut prev_streaming, &mut streaming_version);
        assert_eq!(
            streaming_version, after_first,
            "a steady streaming agent must not bump the counter every tick"
        );

        // Back-date past the window → streaming flips to idle: a transition.
        engine.pty_activity.insert(
            "s1".to_string(),
            std::time::Instant::now()
                .checked_sub(AGENT_STREAMING_WINDOW + std::time::Duration::from_millis(50))
                .expect("the clock is past one streaming window"),
        );
        poll_streaming_transitions(&engine, &mut prev_streaming, &mut streaming_version);
        assert_eq!(
            streaming_version,
            after_first + 1,
            "a streaming->idle transition must bump the counter"
        );

        // And the gate opens: the changed streaming_version makes the next
        // interval run the fingerprint compare.
        let (tx, _rx) = broadcast::channel::<SpineChange>(64);
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);
        check.maybe_check(&engine, 0, streaming_version, &owners, &tx, &workspace_tx);
        assert_eq!(
            check.fp_call_count, 1,
            "a streaming_version change must open the gate"
        );
    }

    /// A tab whose CLI reports a change of status while its screen stays still
    /// still opens the spine check, also at the moment a block has lasted.
    #[test]
    fn a_reported_status_change_with_a_still_screen_triggers_a_check() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.config.ui.attention_indicator = true;
        let script = "printf '\\033]7501;state=blocked\\007'; sleep 5";
        let client = PtyClient::spawn_with_env(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            &paths.root,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while client.program_status().is_empty() {
            assert!(std::time::Instant::now() < deadline, "no report arrived");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        engine.providers.insert(TabId::new("s1-slot"), client);
        let mut prev_streaming = std::collections::HashMap::default();
        let mut streaming_version = 0u64;
        engine.poll_agent_signals();
        poll_streaming_transitions(&engine, &mut prev_streaming, &mut streaming_version);
        let first = streaming_version;
        assert!(!engine.tab_needs_attention("s1-slot"));

        std::thread::sleep(std::time::Duration::from_millis(500));
        engine.poll_agent_signals();
        poll_streaming_transitions(&engine, &mut prev_streaming, &mut streaming_version);
        assert!(engine.tab_needs_attention("s1-slot"));
        assert_ne!(
            streaming_version, first,
            "the block that lasted is a change the browser must get"
        );
        assert!(engine.pty_activity.is_empty(), "the screen never moved");
    }

    #[test]
    fn attention_transition_bumps_version() {
        // Setting and clearing the needs-attention flag must bump the version so
        // the spine change is pushed promptly; a steady state must not.
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let engine_seed = bootstrap_engine(&paths).expect("bootstrap");
        // We mutate the set directly to drive transitions deterministically.
        let mut engine = engine_seed;

        let mut prev: std::collections::HashSet<TabId> = std::collections::HashSet::new();
        let mut version = 0u64;

        // No change yet.
        poll_attention_transitions(&engine, &mut prev, &mut version);
        assert_eq!(version, 0, "an empty, unchanged set must not bump");

        // Set → transition.
        engine
            .needs_attention
            .insert(engine.sessions[0].slot_tab_id().to_owned());
        poll_attention_transitions(&engine, &mut prev, &mut version);
        assert_eq!(version, 1, "raising the flag must bump the version");

        // Steady → no bump.
        poll_attention_transitions(&engine, &mut prev, &mut version);
        assert_eq!(version, 1, "a steady flag must not bump every tick");

        // Clear → transition.
        engine.needs_attention.clear();
        poll_attention_transitions(&engine, &mut prev, &mut version);
        assert_eq!(version, 2, "clearing the flag must bump the version");
    }

    #[tokio::test]
    async fn note_viewed_request_clears_attention_for_a_known_tab() {
        // The web "user is looking at it" ping must route through the actor to the
        // core `note_agent_viewed_if_known`, clearing a flagged tab's attention.
        let (tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        // The agent is flagged for attention before anyone opens it.
        let slot = engine.sessions[0].slot_tab_id().to_string();
        engine.needs_attention.insert(TabId::new(slot.clone()));
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // It starts flagged in the spine projection.
        let spine = handle.spine().await.expect("spine");
        assert_eq!(
            spine
                .sessions
                .iter()
                .find(|s| s.id == "s1")
                .map(|s| s.needs_attention),
            Some(true),
            "the seeded flag must show in the spine"
        );

        // A viewed ping for the real tab clears it.
        handle.note_viewed(slot);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let spine = handle.spine().await.expect("spine");
            let flagged = spine
                .sessions
                .iter()
                .find(|s| s.id == "s1")
                .map(|s| s.needs_attention);
            if flagged == Some(false) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "note_viewed did not clear the attention flag in time"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The SAME published-ownership chain, for a companion terminal.
    ///
    /// Terminal PTY ids are terminal ids and the spine carries terminals in one
    /// flat collection, so the overlay is one more loop over the same snapshot.
    /// The browser consumes it so a terminal pane's take-over card can name the
    /// device driving it rather than guessing from a stale value. The accepted
    /// cost, asserted here: an ownership flip on a terminal now moves the spine
    /// fingerprint and fires `sessions.changed`, exactly as it already did for
    /// an agent tab.
    #[test]
    fn a_terminal_ownership_flip_publishes_the_owner_and_fires_sessions_changed() {
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal_id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        let owners = crate::pty_owners::PtySizeOwners::default();
        let (tx, mut rx) = broadcast::channel::<SpineChange>(64);
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);
        assert!(
            !check.doc.json.contains("input_owner"),
            "an undriven terminal must publish no owner at all"
        );

        owners.claim(&terminal_id, 42);
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert_eq!(
            rx.try_recv(),
            Ok(SpineChange::Sessions),
            "a terminal ownership claim must fire sessions.changed, the accepted \
             cost of publishing the field"
        );
        assert!(
            check.doc.json.contains(r#""input_owner":"42""#),
            "the served spine must carry the terminal's owning connection id: {}",
            check.doc.json
        );

        owners.release(&terminal_id, 42);
        check.maybe_check(&engine, 0, 0, &owners, &tx, &workspace_tx);
        assert!(
            !check.doc.json.contains("input_owner"),
            "a disconnect must clear the terminal's published owner"
        );
    }

    #[test]
    fn prune_exit_triggers_a_check_within_one_interval() {
        // A quiet agent/terminal exit flows through prune_exited_ptys, which
        // returns the pruned entry -> the loop bumps the mutation version -> the
        // very next spine-check interval emits the change, far before the 2s
        // backstop.
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        // A companion terminal backed by a command that exits immediately, so
        // prune_exited_ptys reaps it deterministically.
        engine.config.terminal.command = "true".to_string();
        engine.config.terminal.args = vec![];
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        let (tx, mut rx) = broadcast::channel::<SpineChange>(64);
        // Seed the fingerprint WHILE the terminal is present so its removal is a
        // real diff.
        let owners = crate::pty_owners::PtySizeOwners::default();
        let (workspace_tx, _workspace_rx) = watch::channel(None);
        let mut check = SpineCheck::new(&engine, &owners, &workspace_tx);

        // Wait for the child to exit, then prune (the loop's #4 mutator).
        let mut mutation_version = 0u64;
        let mut bumped = false;
        for _ in 0..300 {
            if !engine.prune_exited_ptys().is_empty() {
                mutation_version += 1;
                bumped = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(bumped, "the quiet terminal must exit and be pruned");

        // A SINGLE spine-check interval later (one maybe_check), the bump opens
        // the gate. The backstop needs many more intervals, so this proves the
        // bump path, not the backstop.
        check.maybe_check(&engine, mutation_version, 0, &owners, &tx, &workspace_tx);
        assert_eq!(
            check.fp_call_count, 1,
            "the prune bump must open the gate on the next interval"
        );

        let mut saw_sessions = false;
        while let Ok(c) = rx.try_recv() {
            if c == SpineChange::Sessions {
                saw_sessions = true;
            }
        }
        assert!(
            saw_sessions,
            "pruning the exited terminal must emit SpineChange::Sessions"
        );
    }

    // ── The raw editor: "Save" persists but does not apply ───────────────────

    /// Write a config.toml that sets only `defaults.start_directory`, leaving
    /// everything else at defaults so a later raw write that also defaults the
    /// `[server]` section is accepted (the raw-save guard rejects host changes).
    fn write_start_dir_config(paths: &DuxPaths, dir: &std::path::Path) {
        std::fs::write(
            &paths.config_path,
            format!(
                "[defaults]\nstart_directory = \"{}\"\n",
                dir.to_string_lossy()
            ),
        )
        .unwrap();
    }

    /// Poll `browse_start_dir` until it equals `want` or the deadline passes.
    /// Reload adoption happens asynchronously (a barrier + worker), so the flip is
    /// observed by polling rather than assumed immediate.
    async fn await_start_dir(handle: &EngineHandle, want: &str) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if handle.browse_start_dir().await.ok().as_deref() == Some(want) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn raw_save_persists_to_disk_but_does_not_apply_until_reload() {
        let (tmp, paths) = temp_paths();
        let dir_a = dux_core::test_scratch::ScratchDir::new();
        let dir_b = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // Baseline: the live config resolves to dir A.
        assert_eq!(
            handle.browse_start_dir().await.ok().as_deref(),
            Some(dir_a.path().to_string_lossy().as_ref())
        );

        // Save a new config pointing at dir B.
        let new_body = format!(
            "[defaults]\nstart_directory = \"{}\"\n",
            dir_b.path().to_string_lossy()
        );
        save_raw(&handle, new_body.clone()).await.expect("write");

        // PERSISTED: the file on disk now carries dir B.
        let on_disk = handle.read_raw_config().await.expect("read");
        assert!(
            on_disk
                .content
                .contains(dir_b.path().to_string_lossy().as_ref()),
            "disk must hold the saved edit"
        );

        // NOT APPLIED: the running config still resolves to dir A, so saving did not
        // adopt. Give any erroneous async adopt a moment to (not) happen.
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        assert_eq!(
            handle.browse_start_dir().await.ok().as_deref(),
            Some(dir_a.path().to_string_lossy().as_ref()),
            "save must not apply the config"
        );

        // Explicit reload is the single apply point: now it flips to dir B.
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("reload");
        assert!(
            await_start_dir(&handle, dir_b.path().to_string_lossy().as_ref()).await,
            "reload must apply the saved config"
        );
    }

    /// The user journey for `allowed_hosts`: edit config.toml by hand, run
    /// "Reload config", and the running Host guard answers by the new list. The
    /// guard holds the very set the live limits hand out, so reading the set is
    /// reading what the guard reads.
    #[tokio::test]
    async fn a_config_reload_hands_allowed_hosts_to_the_running_guard() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let guard_set = handle.live_limits().allowed_hosts();

        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"Box.Example.com:443\"]\n",
        )
        .expect("edit config.toml by hand");
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("reload");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while guard_set.snapshot() != vec!["box.example.com".to_string()] {
            assert!(
                std::time::Instant::now() < deadline,
                "the reload never reached the guard's set: {:?}",
                guard_set.snapshot()
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// A file saved from the web editor and then broken by hand cannot be
    /// adopted; a settings change then must be refused out loud rather than
    /// written over the disk edits from a memory that never saw them.
    #[tokio::test]
    async fn a_settings_change_is_refused_while_an_unadoptable_disk_edit_waits() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        save_raw(&handle, "[ui]\nleft_width_pct = 25\n".to_string())
            .await
            .expect("raw save");
        let broken = "[ui]\nleft_width_pct = 26\n\n[server.auth]\nrequire = \"lan\"\n";
        std::fs::write(&paths.config_path, broken).expect("hand edit");
        let refusal = handle
            .apply_wire(WireCommand::SetSettings(dux_core::wire::SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            }))
            .await
            .expect_err("refused")
            .to_string();
        assert!(refusal.contains("server.auth"), "{refusal}");
        assert!(refusal.contains("was not made"), "{refusal}");
        assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), broken);
    }

    /// The web's "recover config" keeps the file's own `[server.auth]`: a
    /// password set on disk after this dux started is not replaced by the
    /// running config's (here, none).
    #[tokio::test]
    async fn recovering_the_config_keeps_the_files_server_auth() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let hash = dux_core::auth::hash_password(&dux_core::auth::Password::new(
            "set on disk after dux started".to_string(),
        ))
        .expect("hash");
        std::fs::write(
            &paths.config_path,
            format!("[server.auth]\npassword_hash = \"{hash}\"\n"),
        )
        .expect("write");
        handle
            .apply_wire(WireCommand::RecoverConfig {})
            .await
            .expect("recover");
        let after = std::fs::read_to_string(&paths.config_path).expect("read");
        let auth = dux_core::config::auth_section_of(&after).expect("valid");
        assert_eq!(auth.password_hash, hash, "{after}");
    }

    /// A reload that meets an unreadable `[server.auth]` changes nothing at
    /// all, not even the settings beside it that are fine, and says why; the
    /// next good file applies as usual.
    /// config.toml deleted while the server runs: the reload is refused and
    /// the running config (its password included) stays.
    #[tokio::test]
    async fn a_reload_of_a_deleted_config_keeps_the_running_config() {
        let (tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"before.example.com\"]\n",
        )
        .expect("seed config");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let guard_set = handle.live_limits().allowed_hosts();
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("first reload");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while guard_set.snapshot() != vec!["before.example.com".to_string()] {
            assert!(
                std::time::Instant::now() < deadline,
                "the first reload never applied"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let mut statuses = handle.subscribe_status();
        std::fs::remove_file(&paths.config_path).expect("delete");
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("reload request");
        let said = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let status = statuses.recv().await.expect("status");
                if status.message.contains("no longer exists") {
                    return status.message;
                }
            }
        })
        .await
        .expect("a status says the file is gone");
        assert!(said.contains("not reloaded"), "{said}");
        assert_eq!(guard_set.snapshot(), vec!["before.example.com".to_string()]);
    }

    #[tokio::test]
    async fn a_reload_with_an_unreadable_server_auth_keeps_the_running_config() {
        let (tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"before.example.com\"]\n",
        )
        .expect("seed config");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let guard_set = handle.live_limits().allowed_hosts();
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("first reload");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while guard_set.snapshot() != vec!["before.example.com".to_string()] {
            assert!(
                std::time::Instant::now() < deadline,
                "the first reload never applied"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        for broken_auth in [
            "[server.auth\n",
            "[server.auth]\npassword_hash = \"not-a-hash\"\n",
            "[server.auth]\nsession_idle_seconds = true\n",
        ] {
            let mut statuses = handle.subscribe_status();
            std::fs::write(
                &paths.config_path,
                format!("[server]\nallowed_hosts = [\"after.example.com\"]\n\n{broken_auth}"),
            )
            .expect("edit config.toml by hand");
            handle
                .apply_wire(WireCommand::ReloadConfig {})
                .await
                .expect("reload request");
            let said = tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let status = statuses.recv().await.expect("status");
                    if status.message.contains("server.auth") {
                        return status.message;
                    }
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{broken_auth:?}: no status named [server.auth]"));
            assert!(said.contains("not reloaded"), "{said}");
            assert_eq!(
                guard_set.snapshot(),
                vec!["before.example.com".to_string()],
                "{broken_auth:?}: the whole reload is refused"
            );
        }

        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"after.example.com\"]\n",
        )
        .expect("fix config.toml");
        handle
            .apply_wire(WireCommand::ReloadConfig {})
            .await
            .expect("reload");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while guard_set.snapshot() != vec!["after.example.com".to_string()] {
            assert!(
                std::time::Instant::now() < deadline,
                "the good reload never applied"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// The web editor still leaves the perimeter to the terminal, but the
    /// refusal must not send anyone to restart for a list a reload applies.
    #[tokio::test]
    async fn the_web_editor_refuses_an_allowed_hosts_edit_and_names_reload_not_restart() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let refusal = save_raw(
            &handle,
            "[server]\nallowed_hosts = [\"box.example.com\"]\n".to_string(),
        )
        .await
        .expect_err("an allowed_hosts edit from the browser is refused")
        .to_string();
        assert!(refusal.contains("allowed_hosts"), "{refusal}");
        assert!(refusal.to_lowercase().contains("reload"), "{refusal}");
        assert!(!refusal.contains("restart"), "{refusal}");

        let refusal = save_raw(&handle, "[server]\nhost = \"0.0.0.0\"\n".to_string())
            .await
            .expect_err("a host edit from the browser is refused")
            .to_string();
        assert!(
            refusal.contains("restart"),
            "host still needs a restart: {refusal}"
        );
    }

    #[tokio::test]
    async fn config_static_mutation_after_a_raw_save_does_not_clobber_it() {
        let (tmp, paths) = temp_paths();
        let dir_a = dux_core::test_scratch::ScratchDir::new();
        let dir_b = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // Save dir B (persist-only; memory still on dir A).
        let new_body = format!(
            "[defaults]\nstart_directory = \"{}\"\n",
            dir_b.path().to_string_lossy()
        );
        save_raw(&handle, new_body).await.expect("write");

        // Now toggle a config-static setting. Its wholesale toml_edit patch would
        // serialize the (stale) in-memory config over the file, reverting the
        // saved dir B back to dir A, UNLESS the handler reconciles with disk first.
        handle
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .await
            .expect("toggle");

        // The saved edit survived on disk: the toggle reconciled instead of clobbering.
        let on_disk = handle.read_raw_config().await.expect("read");
        assert!(
            on_disk
                .content
                .contains(dir_b.path().to_string_lossy().as_ref()),
            "the config-static mutation must not clobber the saved start_directory"
        );
        assert!(
            !on_disk
                .content
                .contains(dir_a.path().to_string_lossy().as_ref()),
            "the stale dir A must not have been written back"
        );

        // And the reconcile adopted dir B, so the live config now resolves to it.
        assert!(
            await_start_dir(&handle, dir_b.path().to_string_lossy().as_ref()).await,
            "reconcile must adopt the saved config"
        );
    }

    /// A config-static change that comes in while a raw save still waits for
    /// the file's lock arrives after that save, not before: it takes the saved
    /// file on once the save lands, instead of writing the older memory back
    /// over it, and neither wait keeps the engine loop from answering.
    #[tokio::test(flavor = "multi_thread")]
    async fn config_static_mutation_behind_an_unanswered_raw_save_waits_for_it() {
        let (tmp, paths) = temp_paths();
        let dir_a = dux_core::test_scratch::ScratchDir::new();
        let dir_b = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");

        // Another writer holds the lock, so the save cannot be answered until
        // it is let go.
        let held = dux_core::config_write::ConfigFileLock::acquire(&paths.config_path)
            .expect("hold the config lock");
        let new_body = format!(
            "[defaults]\nstart_directory = \"{}\"\n",
            dir_b.path().to_string_lossy()
        );
        let saving = {
            let handle = handle.clone();
            let token = opened.token.clone();
            tokio::spawn(async move { handle.write_raw_config(new_body, Some(token)).await })
        };
        // Let the save reach the engine and start waiting on the lock.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let toggling = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
                    .await
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        let answered =
            tokio::time::timeout(std::time::Duration::from_millis(500), handle.spine_json()).await;
        assert!(
            answered.is_ok(),
            "the engine loop must answer while the save waits for the lock"
        );

        drop(held);
        saving.await.expect("the save task").expect("the save");
        toggling
            .await
            .expect("the change task")
            .expect("the change that arrived behind the save");

        // The toggle's own write is lazy, so wait for it to land before
        // judging what the file holds.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let mut on_disk = handle.read_raw_config().await.expect("read");
        while !on_disk.content.contains("show_changes_pane = false") {
            assert!(
                std::time::Instant::now() < deadline,
                "the toggle never reached the file: {}",
                on_disk.content
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            on_disk = handle.read_raw_config().await.expect("read");
        }
        assert!(
            on_disk
                .content
                .contains(dir_b.path().to_string_lossy().as_ref()),
            "the config-static change must not write the older start_directory back \
             over the raw save: {}",
            on_disk.content
        );
        assert!(
            !on_disk
                .content
                .contains(dir_a.path().to_string_lossy().as_ref()),
            "the stale dir A must not have been written back"
        );
        assert!(
            await_start_dir(&handle, dir_b.path().to_string_lossy().as_ref()).await,
            "the change must take the saved file on"
        );
    }

    /// A config-static change that comes in while a raw save still waits for
    /// the file's lock, and whose saved file dux will not take on, is refused
    /// once the save lands, as a change arriving after that save is.
    #[tokio::test(flavor = "multi_thread")]
    async fn config_static_mutation_behind_an_unanswered_raw_save_dux_refuses_is_refused() {
        let (tmp, paths) = temp_paths();
        let dir_a = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");

        let held = dux_core::config_write::ConfigFileLock::acquire(&paths.config_path)
            .expect("hold the config lock");
        // A log written into dux's own database: the save writes it, and the
        // running settings cannot take it on.
        let new_body = format!(
            "[logging]\npath = \"{}\"\n",
            paths.sessions_db_path.to_string_lossy()
        );
        let saving = {
            let handle = handle.clone();
            let token = opened.token.clone();
            let new_body = new_body.clone();
            tokio::spawn(async move { handle.write_raw_config(new_body, Some(token)).await })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        let toggling = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
                    .await
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));

        drop(held);
        saving.await.expect("the save task").expect("the save");
        let refused = toggling
            .await
            .expect("the change task")
            .expect_err("a change over a file dux cannot take on is refused")
            .to_string();
        assert!(
            refused.starts_with(
                "config.toml was changed outside dux, and this change was not made because \
                 the running settings cannot take that file on: "
            ),
            "{refused}"
        );
        assert!(
            refused.contains("[logging] path points at sessions.sqlite3"),
            "{refused}"
        );
        assert!(
            refused.ends_with("The running settings are unchanged. Fix the file, then try again."),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(&paths.config_path).unwrap(),
            new_body,
            "the refused change wrote nothing over the save"
        );
    }

    /// Wait until `config.toml` holds `want`, since a settings change may
    /// write it lazily.
    async fn await_file_holding(paths: &DuxPaths, want: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let on_disk = std::fs::read_to_string(&paths.config_path).unwrap_or_default();
            if on_disk.contains(want) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "config.toml never held {want:?}: {on_disk}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    /// A raw save that puts the file back to the text dux last loaded, after
    /// a settings change moved it on, still leaves the file ahead of memory:
    /// the next settings change takes the saved file on first.
    #[tokio::test]
    async fn a_raw_save_back_to_the_loaded_text_is_taken_on_by_the_next_change() {
        let (tmp, paths) = temp_paths();
        let loaded = "[ui]\ncopy_on_select = true\n";
        std::fs::write(&paths.config_path, loaded).unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        handle
            .apply_wire(WireCommand::SetSettings(dux_core::wire::SettingsPatch {
                copy_on_select: Some(false),
                ..Default::default()
            }))
            .await
            .expect("the first change");
        await_file_holding(&paths, "copy_on_select = false").await;

        save_raw(&handle, loaded).await.expect("the raw save");

        handle
            .apply_wire(WireCommand::SetChangesPaneVisible { visible: false })
            .await
            .expect("the next change");
        let running = handle.bootstrap().await.expect("bootstrap");
        assert!(
            running.copy_on_select,
            "the next change took the saved file on, so the first change is undone"
        );
        assert!(!running.show_changes_pane, "the next change was made");
    }

    /// An engine loop's service over a `config.toml` holding `text`, driven by
    /// hand so a test decides when a reload lands and when the loop drains.
    fn raw_save_loop(
        text: &str,
    ) -> (
        dux_core::test_scratch::ScratchDir,
        DuxPaths,
        Engine,
        EngineHandle,
        EngineService,
    ) {
        let (tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, text).unwrap();
        let engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        (tmp, paths, engine, handle, svc)
    }

    /// Queue a raw save of `saved` over a file holding `over`, as the loop
    /// does with the editor's save.
    fn queue_raw_save(
        engine: &mut Engine,
        svc: &mut EngineService,
        over: &str,
        saved: &str,
    ) -> oneshot::Receiver<Result<(), RawWriteError>> {
        let (reply, answer) = oneshot::channel();
        handle_request(
            engine,
            EngineRequest::WriteRawConfig(
                saved.to_string(),
                Some(dux_core::config_write::read_token(Some(over))),
                reply,
            ),
            &mut svc.status,
            &svc.config_reload_tx,
            &mut svc.config_disk_ahead,
            &mut svc.pending_raw_saves,
            &svc.pty_input_owners,
        );
        answer
    }

    /// Wait for the running reload's result and handle it as the loop does.
    fn land_the_reload(engine: &mut Engine, svc: &mut EngineService) {
        let read = loop {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the reload ends");
            if matches!(event, dux_core::worker::WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let reaction = engine.process_worker_event(read);
        svc.apply_reload_followup(engine, reaction);
    }

    /// Drain the loop until the raw save is answered, as the loop does on
    /// each turn.
    fn drain_until_answered(
        engine: &mut Engine,
        svc: &mut EngineService,
        answer: &mut oneshot::Receiver<Result<(), RawWriteError>>,
    ) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            svc.drain_requests(engine);
            match answer.try_recv() {
                Ok(result) => {
                    assert!(result.is_ok(), "the save wrote: {result:?}");
                    return;
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the save is never answered"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(oneshot::error::TryRecvError::Closed) => panic!("the save's reply was dropped"),
            }
        }
    }

    /// Edit `config.toml` by hand to `text`, then make a settings change
    /// through the loop: a change that re-reads the file takes `text` on, and
    /// one that does not leaves memory as it was.
    fn hand_edit_then_change(
        paths: &DuxPaths,
        engine: &mut Engine,
        handle: &EngineHandle,
        svc: &mut EngineService,
        text: &str,
    ) {
        std::fs::write(&paths.config_path, text).unwrap();
        let (reply, mut changed) = oneshot::channel();
        handle
            .req_tx
            .try_send(EngineRequest::ApplyWire(
                WireCommand::SetChangesPaneVisible { visible: false },
                reply,
                StatusScope::All,
                None,
                RowAsker::default(),
            ))
            .expect("the change is sent");
        svc.drain_requests(engine);
        assert!(
            matches!(changed.try_recv(), Ok(Ok(_))),
            "the change is made"
        );
        assert!(!engine.config.ui.show_changes_pane, "the change is made");
    }

    /// A reload that took a raw save's file on before the loop answered the
    /// save leaves memory matching the file, so the next settings change is
    /// applied without re-reading the file.
    #[test]
    fn a_raw_save_a_reload_already_took_on_does_not_leave_the_file_ahead() {
        let before = "[ui]\nleft_width_pct = 20\n";
        let (_tmp, paths, mut engine, handle, mut svc) = raw_save_loop(before);
        let saved = "[ui]\nleft_width_pct = 30\n";
        let mut answer = queue_raw_save(&mut engine, &mut svc, before, saved);

        // A reload waits for the queued save, so it reads the saved file; its
        // event is handled before the loop next looks at the save.
        engine
            .apply(dux_core::engine::Command::ReloadConfig)
            .expect("the reload starts");
        land_the_reload(&mut engine, &mut svc);
        assert_eq!(
            engine.config.ui.left_width_pct, 30,
            "the reload took the save on"
        );
        drain_until_answered(&mut engine, &mut svc, &mut answer);

        hand_edit_then_change(
            &paths,
            &mut engine,
            &handle,
            &mut svc,
            "[ui]\nleft_width_pct = 40\n",
        );
        assert_eq!(
            engine.config.ui.left_width_pct, 30,
            "the change did not re-read the file"
        );
    }

    /// A reload that took a raw save on and then re-applied a settings change
    /// it had deferred leaves memory matching the file it wrote, so the next
    /// settings change is applied without re-reading the file.
    #[test]
    fn a_raw_save_a_reload_took_on_with_a_deferred_change_does_not_leave_the_file_ahead() {
        let before = "[ui]\nleft_width_pct = 20\n";
        let (_tmp, paths, mut engine, handle, mut svc) = raw_save_loop(before);
        let mut answer =
            queue_raw_save(&mut engine, &mut svc, before, "[ui]\nleft_width_pct = 30\n");
        engine
            .apply(dux_core::engine::Command::ReloadConfig)
            .expect("the reload starts");
        let env = std::collections::BTreeMap::from([("API".to_string(), "k".to_string())]);
        engine
            .apply(dux_core::engine::Command::PersistGlobalEnv { env: env.clone() })
            .expect("the change is deferred");
        land_the_reload(&mut engine, &mut svc);
        assert_eq!(
            engine.config.ui.left_width_pct, 30,
            "the reload took the save on"
        );
        assert_eq!(
            engine.config.env, env,
            "the reload re-applied the deferred change"
        );
        drain_until_answered(&mut engine, &mut svc, &mut answer);

        hand_edit_then_change(
            &paths,
            &mut engine,
            &handle,
            &mut svc,
            "[ui]\nleft_width_pct = 40\n",
        );
        assert_eq!(
            engine.config.ui.left_width_pct, 30,
            "the change did not re-read the file"
        );
    }

    /// A reload that read the file after two raw saves took the later one on,
    /// so answering both leaves the file not ahead of memory.
    #[test]
    fn two_raw_saves_a_reload_took_on_do_not_leave_the_file_ahead() {
        let before = "[ui]\nleft_width_pct = 20\n";
        let (_tmp, paths, mut engine, handle, mut svc) = raw_save_loop(before);
        let first = "[ui]\nleft_width_pct = 30\n";
        let mut first_answer = queue_raw_save(&mut engine, &mut svc, before, first);
        let mut second_answer =
            queue_raw_save(&mut engine, &mut svc, first, "[ui]\nleft_width_pct = 35\n");
        engine
            .apply(dux_core::engine::Command::ReloadConfig)
            .expect("the reload starts");
        land_the_reload(&mut engine, &mut svc);
        assert_eq!(
            engine.config.ui.left_width_pct, 35,
            "the reload took the later save on"
        );
        drain_until_answered(&mut engine, &mut svc, &mut first_answer);
        drain_until_answered(&mut engine, &mut svc, &mut second_answer);

        hand_edit_then_change(
            &paths,
            &mut engine,
            &handle,
            &mut svc,
            "[ui]\nleft_width_pct = 40\n",
        );
        assert_eq!(
            engine.config.ui.left_width_pct, 35,
            "the change did not re-read the file"
        );
    }

    /// A raw save queued while a reload runs is written after that reload
    /// read the file, so that reload does not take it on: the next settings
    /// change takes the saved file on first.
    #[test]
    fn a_raw_save_queued_during_a_reload_is_taken_on_by_the_next_change() {
        let before = "[ui]\nleft_width_pct = 20\n";
        let (_tmp, paths, mut engine, handle, mut svc) = raw_save_loop(before);
        engine
            .apply(dux_core::engine::Command::ReloadConfig)
            .expect("the reload starts");
        let saved = "[ui]\nleft_width_pct = 30\n";
        let mut answer = queue_raw_save(&mut engine, &mut svc, before, saved);
        land_the_reload(&mut engine, &mut svc);
        assert_eq!(
            engine.config.ui.left_width_pct, 20,
            "the reload read the file before the save"
        );
        drain_until_answered(&mut engine, &mut svc, &mut answer);

        hand_edit_then_change(&paths, &mut engine, &handle, &mut svc, saved);
        assert_eq!(
            engine.config.ui.left_width_pct, 30,
            "the change took the saved file on"
        );
    }

    // -----------------------------------------------------------------------
    // WritePty input classification
    // -----------------------------------------------------------------------

    /// Drive one `EngineRequest` straight through `handle_request`, the way the
    /// actor loop does, with throwaway channels. Nothing here reads the status
    /// or reload plumbing; it exists so the request handler can be exercised
    /// without spawning the actor thread.
    fn run_request(engine: &mut Engine, req: EngineRequest) {
        let (tx, _rx) = broadcast::channel(8);
        let (clear_tx, _clear_rx) = broadcast::channel(8);
        let (snapshot_tx, _snapshot_rx) = watch::channel(Vec::new());
        let mut status = StatusEmitter::new(
            tx,
            clear_tx,
            snapshot_tx,
            Arc::new(AtomicUsize::new(1)),
            dux_core::statusline::LiveStatusKeys::default(),
            dux_core::operations::Operations::default(),
        );
        let (config_reload_tx, _config_rx) = broadcast::channel(8);
        let mut disk_ahead = false;
        let mut raw_saves = Vec::new();
        let owners = crate::pty_owners::PtySizeOwners::default();
        handle_request(
            engine,
            req,
            &mut status,
            &config_reload_tx,
            &mut disk_ahead,
            &mut raw_saves,
            &owners,
        );
    }

    /// A `cat`-backed companion terminal on a bootstrapped engine, so a
    /// `WritePty` actually reaches a live PTY.
    fn engine_with_terminal() -> (dux_core::test_scratch::ScratchDir, Engine, String) {
        let (tmp, paths) = temp_paths();
        {
            let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
            store
                .create_session(&sample_session(
                    "s1",
                    "p1",
                    "feat",
                    paths.root.to_string_lossy().as_ref(),
                ))
                .unwrap();
        }
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        (tmp, engine, id)
    }

    /// A forwarded wheel notch must stamp the pointer window: unstamped, the
    /// repaint the child answers with reads as the agent working, and an idle
    /// agent shows Working for as long as you scroll.
    #[test]
    fn a_forwarded_wheel_stamps_the_pointer_window() {
        let (_tmp, mut engine, id) = engine_with_terminal();

        run_request(
            &mut engine,
            EngineRequest::WritePty(id.clone(), b"\x1b[<64;10;5M".to_vec()),
        );

        assert!(
            engine.recent_pointer_input(&id),
            "a forwarded wheel must stamp the pointer window so the repaint it \
             causes is not read as working"
        );
        assert!(!engine.is_typing(&id), "and it must never read as typing");
    }

    #[test]
    fn a_real_keystroke_still_stamps_only_the_typing_window() {
        let (_tmp, mut engine, id) = engine_with_terminal();

        run_request(
            &mut engine,
            EngineRequest::WritePty(id.clone(), b"x".to_vec()),
        );

        assert!(engine.is_typing(&id), "a keystroke still lights Typing");
        assert!(
            !engine.recent_pointer_input(&id),
            "and it must not stamp the pointer window"
        );
    }

    #[test]
    fn a_focus_report_stamps_neither_window() {
        let (_tmp, mut engine, id) = engine_with_terminal();

        run_request(
            &mut engine,
            EngineRequest::WritePty(id.clone(), b"\x1b[I".to_vec()),
        );

        assert!(!engine.is_typing(&id));
        assert!(
            !engine.recent_pointer_input(&id),
            "merely focusing a terminal is not pointer input either"
        );
    }

    #[test]
    fn a_write_to_an_unknown_id_stamps_nothing() {
        let (_tmp, mut engine, _id) = engine_with_terminal();

        run_request(
            &mut engine,
            EngineRequest::WritePty("nobody".to_string(), b"\x1b[<64;10;5M".to_vec()),
        );

        assert!(
            !engine.recent_pointer_input("nobody"),
            "a write that reached no PTY must not accumulate a stamp"
        );
    }

    // -----------------------------------------------------------------------
    // Spine-mutation gate (`request_mutates_spine`)
    // -----------------------------------------------------------------------

    /// A reply channel whose receiver is dropped immediately. The gate only ever
    /// inspects the discriminant, so nothing is ever sent on these.
    fn dead_reply<T>() -> oneshot::Sender<T> {
        oneshot::channel().0
    }

    /// Every `EngineRequest` kind paired with the answer `request_mutates_spine`
    /// owes it. Building the values needs only channels, so this stays a pure
    /// unit test: no engine, no PTY, no I/O.
    ///
    /// This list is NOT what makes the gate exhaustive (the wildcard-free `match`
    /// in `request_mutates_spine` is, and adding a variant breaks the build until
    /// somebody answers for it). What it pins is the ANSWERS: an arm that
    /// silently answers `false` for a mutator below fails here.
    fn request_kind_answers() -> Vec<(&'static str, EngineRequest, bool)> {
        let mut answers = vec![
            (
                "ApplyWire",
                EngineRequest::ApplyWire(
                    WireCommand::SetChangesPaneVisible { visible: true },
                    dead_reply(),
                    StatusScope::All,
                    None,
                    RowAsker::default(),
                ),
                true,
            ),
            (
                "EmitStatus",
                EngineRequest::EmitStatus(WireStatus::new("info", "hello")),
                false,
            ),
            (
                "ClearStatus",
                EngineRequest::ClearStatus("op-example".to_string()),
                false,
            ),
            (
                "SubscribePty",
                EngineRequest::SubscribePty(
                    "s1".into(),
                    PaneVisibility::OnScreen,
                    RowAsker::default(),
                    dead_reply(),
                ),
                true,
            ),
            (
                "WritePty",
                EngineRequest::WritePty("s1".into(), b"hello".to_vec()),
                true,
            ),
            (
                "ResizePty",
                EngineRequest::ResizePty("s1".into(), 24, 80, 1),
                false,
            ),
            (
                "PtyGridSize",
                EngineRequest::PtyGridSize("s1".into(), dead_reply()),
                false,
            ),
            ("NoteViewed", EngineRequest::NoteViewed("s1".into()), true),
            ("PtyShown", EngineRequest::PtyShown("s1".into()), true),
            (
                "SubscribeTerminal",
                EngineRequest::SubscribeTerminal("t1".into(), dead_reply()),
                false,
            ),
            (
                "CreateTerminal",
                EngineRequest::CreateTerminal("s1".into(), None, RowAsker::default(), dead_reply()),
                true,
            ),
            (
                "CreateProjectTerminal",
                EngineRequest::CreateProjectTerminal("p1".into(), None, dead_reply()),
                true,
            ),
            (
                "ProjectDeleteInputs",
                EngineRequest::ProjectDeleteInputs("p1".into(), dead_reply()),
                false,
            ),
        ];
        answers.extend(request_kind_answers_second());
        answers.extend(request_kind_answers_third());
        answers.extend(request_kind_answers_fourth());
        answers
    }

    /// The second part of [`request_kind_answers`].
    fn request_kind_answers_second() -> Vec<(&'static str, EngineRequest, bool)> {
        vec![
            (
                "CreateStandaloneTerminal",
                EngineRequest::CreateStandaloneTerminal(None, dead_reply()),
                true,
            ),
            (
                "TerminalOwnerOf",
                EngineRequest::TerminalOwnerOf("t1".into(), dead_reply()),
                false,
            ),
            (
                "TerminalRoot",
                EngineRequest::TerminalRoot("t1".into(), dead_reply()),
                false,
            ),
            (
                "CreateTerminalRowTab",
                EngineRequest::CreateTerminalRowTab(
                    "trow-1".into(),
                    None,
                    RowAsker::default(),
                    dead_reply(),
                ),
                true,
            ),
            (
                "TerminalRowOf",
                EngineRequest::TerminalRowOf("t1".into(), dead_reply()),
                false,
            ),
            (
                "TerminalRowOpen",
                EngineRequest::TerminalRowOpen("trow-1".into(), dead_reply()),
                false,
            ),
            (
                "CreateAgentTab",
                EngineRequest::CreateAgentTab(
                    "s1".into(),
                    None,
                    None,
                    RowAsker::default(),
                    dead_reply(),
                ),
                true,
            ),
            (
                "TabSession",
                EngineRequest::TabSession("t1".into(), dead_reply()),
                false,
            ),
            (
                "CreateAgentBranchPlan",
                EngineRequest::CreateAgentBranchPlan("p1".into(), "name".into(), dead_reply()),
                false,
            ),
            (
                "PullRequestResolutionInputs",
                EngineRequest::PullRequestResolutionInputs(dead_reply()),
                false,
            ),
            (
                "SessionWorktree",
                EngineRequest::SessionWorktree("s1".into(), dead_reply()),
                false,
            ),
            (
                "SessionBranchDeleteInputs",
                EngineRequest::SessionBranchDeleteInputs("s1".into(), dead_reply()),
                false,
            ),
            (
                "PullRequestBranches",
                EngineRequest::PullRequestBranches("s1".into(), dead_reply()),
                false,
            ),
            (
                "RenamePushedProbe",
                EngineRequest::RenamePushedProbe("s1".into(), dead_reply()),
                false,
            ),
            (
                "StandaloneFolder",
                EngineRequest::StandaloneFolder("s1".into(), dead_reply()),
                false,
            ),
            (
                "NewFolderLookup",
                EngineRequest::NewFolderLookup("otter".into(), dead_reply()),
                false,
            ),
            (
                "PtyKeyForPaneId",
                EngineRequest::PtyKeyForPaneId("s1".into(), dead_reply()),
                false,
            ),
        ]
    }

    /// The third part of [`request_kind_answers`].
    fn request_kind_answers_third() -> Vec<(&'static str, EngineRequest, bool)> {
        vec![
            (
                "ClosingState",
                EngineRequest::ClosingState("t1".into(), dead_reply()),
                false,
            ),
            (
                "ClaimHint",
                EngineRequest::ClaimHint(TeachingHint::LinkForward, dead_reply()),
                false,
            ),
            ("ResetHints", EngineRequest::ResetHints(dead_reply()), false),
            (
                "DuxCreatedStandaloneFolders",
                EngineRequest::DuxCreatedStandaloneFolders(dead_reply()),
                false,
            ),
            (
                "FileDropDestination",
                EngineRequest::FileDropDestination("s1".into(), dead_reply()),
                false,
            ),
            (
                "FileDropTreeDestination",
                EngineRequest::FileDropTreeDestination("s1".into(), "src".into(), dead_reply()),
                false,
            ),
            (
                "FileDropRefreshTarget",
                EngineRequest::FileDropRefreshTarget("s1".into(), dead_reply()),
                false,
            ),
            (
                "ProjectPath",
                EngineRequest::ProjectPath("p1".into(), dead_reply()),
                false,
            ),
            (
                "ResourceTargets",
                EngineRequest::ResourceTargets(dead_reply()),
                false,
            ),
            ("Bootstrap", EngineRequest::Bootstrap(dead_reply()), false),
            ("Providers", EngineRequest::Providers(dead_reply()), false),
            ("Spine", EngineRequest::Spine(dead_reply()), false),
            ("SpineJson", EngineRequest::SpineJson(dead_reply()), false),
            (
                "Session",
                EngineRequest::Session("s1".into(), dead_reply()),
                false,
            ),
            (
                "NextChangesRev",
                EngineRequest::NextChangesRev("s1".into(), dead_reply()),
                false,
            ),
            (
                "ConversationReport",
                EngineRequest::ConversationReport(Box::new(
                    dux_core::conversation::report::SocketReport {
                        token: String::new(),
                        cli: "codex".into(),
                        event: dux_core::conversation::report::SocketEvent::Nothing,
                        id: None,
                        time_ms: 0,
                        transcript_path: None,
                        status: None,
                    },
                )),
                false,
            ),
            (
                "EditorDefault",
                EngineRequest::EditorDefault(dead_reply()),
                false,
            ),
            (
                "BrowseStartDir",
                EngineRequest::BrowseStartDir(dead_reply()),
                false,
            ),
            (
                "PullBeforeCreate",
                EngineRequest::PullBeforeCreate(dead_reply()),
                false,
            ),
            (
                "StandaloneShortcutInputs",
                EngineRequest::StandaloneShortcutInputs(dead_reply()),
                false,
            ),
            (
                "RefreshChangedFiles",
                EngineRequest::RefreshChangedFiles("/tmp/wt".into()),
                false,
            ),
        ]
    }

    /// The fourth part of [`request_kind_answers`].
    fn request_kind_answers_fourth() -> Vec<(&'static str, EngineRequest, bool)> {
        vec![
            (
                "ProjectWorktreeInputs",
                EngineRequest::ProjectWorktreeInputs("p1".into(), dead_reply()),
                false,
            ),
            (
                "WireAdmissionRefusal",
                EngineRequest::WireAdmissionRefusal(
                    Box::new(WireCommand::RemoveProject {
                        project_id: "p1".into(),
                    }),
                    dead_reply(),
                ),
                false,
            ),
            (
                "AdmitManagerRemoval",
                EngineRequest::AdmitManagerRemoval {
                    project_id: "p1".into(),
                    path: "/tmp/wt".into(),
                    asked: dux_core::worktree_manager::RemovalAsked::Duxs(
                        dux_core::worktree_manager::BranchRemoval::Keep,
                    ),
                    reply: dead_reply(),
                },
                false,
            ),
            (
                "AdmitLeftoverRemoval",
                EngineRequest::AdmitLeftoverRemoval {
                    project_id: "p1".into(),
                    path: "/tmp/wt".into(),
                    delete_branches: Vec::new(),
                    reply: dead_reply(),
                },
                false,
            ),
            (
                "DestructiveCheck",
                EngineRequest::DestructiveCheck("/tmp/wt".into(), dead_reply()),
                false,
            ),
            (
                "SessionStartupLogContext",
                EngineRequest::SessionStartupLogContext("s1".into(), dead_reply()),
                false,
            ),
            (
                "ProjectStartupLogContext",
                EngineRequest::ProjectStartupLogContext("p1".into(), dead_reply()),
                false,
            ),
            (
                "ReadRawConfig",
                EngineRequest::ReadRawConfig(dead_reply()),
                false,
            ),
            (
                "WriteRawConfig",
                EngineRequest::WriteRawConfig("x = 1".into(), None, dead_reply()),
                false,
            ),
            (
                "FirstLoadInputs",
                EngineRequest::FirstLoadInputs(dead_reply()),
                false,
            ),
            (
                "MarkVersionSeen",
                EngineRequest::MarkVersionSeen("1.2.3".into(), dead_reply()),
                false,
            ),
            (
                "ManagedWorkingCopies",
                EngineRequest::ManagedWorkingCopies(Vec::new(), dead_reply()),
                false,
            ),
            (
                "RecordManagedWorktreeStatus",
                EngineRequest::RecordManagedWorktreeStatus(
                    "s1".into(),
                    dux_core::git::FolderRepoStatus::Missing,
                    std::time::Instant::now(),
                    dead_reply(),
                ),
                true,
            ),
            (
                "RecordFolderRepoStatus",
                EngineRequest::RecordFolderRepoStatus(
                    "sa1".into(),
                    dux_core::git::FolderRepoStatus::WorkingRepo,
                    std::time::Instant::now(),
                    dead_reply(),
                ),
                true,
            ),
            ("Shutdown", EngineRequest::Shutdown(dead_reply()), true),
        ]
    }

    #[test]
    fn spine_gate_answers_every_request_kind_as_documented() {
        for (name, req, expected) in request_kind_answers() {
            assert_eq!(
                request_mutates_spine(&req),
                expected,
                "request_mutates_spine({name}) must answer {expected}"
            );
        }
    }

    /// Run exactly one iteration of the real actor loop and hand the engine back.
    /// `control` is consulted at the TOP of each iteration, so answering
    /// `Continue` once and `Exit` afterwards runs the body exactly once. The
    /// handle is kept alive for the duration so the request channel does not read
    /// as disconnected.
    fn one_loop_iteration(engine: Engine) -> Engine {
        let (handle, ends) = build_actor_channels(&engine);
        let mut ran = false;
        let surface = ServeSurface::DuxServer;
        let engine = run_engine_loop(engine, ends, ShutdownEcho::Silent, surface, move || {
            if ran {
                LoopControl::Exit
            } else {
                ran = true;
                LoopControl::Continue
            }
        });
        drop(handle);
        engine
    }

    /// The changed-files poll cadence (2s busy / 10s idle) is picked from
    /// `Engine::has_active_processes`, and the web surface has to keep that flag
    /// true while any PTY is alive. It never stored to the flag at all, so
    /// `dux server` polled on the 10-second idle cadence however many agents and
    /// terminals were running. Both directions matter: the flag must rise when a
    /// process appears and fall when it exits.
    #[test]
    fn the_loop_keeps_has_active_processes_in_step_with_live_ptys() {
        use std::sync::atomic::Ordering;

        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let flag = Arc::clone(&engine.has_active_processes);

        engine = one_loop_iteration(engine);
        assert!(
            !flag.load(Ordering::Relaxed),
            "with no PTYs alive the workspace is idle"
        );

        // `read` blocks on stdin, so this child stays up until the test feeds it a
        // line. No polling, no load: it simply waits.
        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "read line".to_string()],
            &paths.root,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1"), client);
        engine = one_loop_iteration(engine);
        assert!(
            flag.load(Ordering::Relaxed),
            "a live provider PTY must mark the workspace active"
        );

        // Let the child finish. The loop's own exit prune drops it from
        // `providers`, and the flag has to follow it back down.
        engine
            .providers
            .get(TabIdRef::new("s1"))
            .expect("provider")
            .write_bytes(b"\n")
            .expect("write to pty");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            engine = one_loop_iteration(engine);
            if !flag.load(Ordering::Relaxed) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the flag never fell back to false after the last PTY exited"
            );
        }
    }

    /// Publish the workspace document now, as the spine check would on its tick.
    fn publish_document(svc: &mut EngineService, engine: &Engine) {
        svc.note_mutation();
        svc.spine_check.check(
            engine,
            svc.mutation_version,
            svc.streaming_version,
            &svc.pty_input_owners,
            &svc.spine_change_tx,
            &svc.workspace_tx,
        );
    }

    /// A close's final never reaches a browser before the document that drops
    /// the closing row it names.
    #[tokio::test]
    async fn a_closes_final_follows_the_document_without_its_row() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = Vec::new();
        let (handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let mut statuses = handle.subscribe_status();
        let docs = handle.workspace_docs();
        let (id, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal");
        engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: id.clone(),
                force: false,
            })
            .expect("closed");
        publish_document(&mut svc, &engine);
        let listed = |docs: &watch::Receiver<Option<Arc<WorkspaceDoc>>>| {
            docs.borrow()
                .as_ref()
                .expect("a document")
                .json
                .contains(&id)
        };
        assert!(listed(&docs), "test premise: the document draws it closing");
        let key = dux_core::engine::close_pty_status_key(&id);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            svc.run_maintenance(&mut engine);
            if let Ok(status) = statuses.try_recv()
                && status.key.as_deref() == Some(key.as_str())
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the close's final never came"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        assert!(
            !listed(&docs),
            "the document dropped the row before its final went out"
        );
    }

    /// A shell of a row close that leaves before the others is a change to the
    /// document, though the close has no final yet.
    #[tokio::test]
    async fn a_closing_shell_that_leaves_before_its_close_ends_changes_the_document() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = Vec::new();
        let (_handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let (quick, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("a terminal");
        let row = engine.terminal_row_id(&quick).expect("its row").to_string();
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP INT; echo ready; while :; do sleep 1; done".to_string(),
        ];
        let (stubborn, _) = engine
            .create_terminal_row_tab(&row, 24, 80)
            .expect("a second tab");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !engine.companion_terminals[&stubborn].client.has_output() {
            assert!(std::time::Instant::now() < deadline, "never printed");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        engine
            .apply(dux_core::engine::Command::DeleteTerminalRow {
                row_id: row,
                force: false,
            })
            .expect("closed");

        let before = svc.mutation_version;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while engine.closing_state(&quick).is_some() {
            assert!(std::time::Instant::now() < deadline, "never reaped");
            svc.run_maintenance(&mut engine);
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        assert_ne!(svc.mutation_version, before);
        assert!(engine.closing_state(&stubborn).is_some(), "the close waits");
        engine
            .apply(dux_core::engine::Command::DeleteTerminal {
                terminal_id: stubborn,
                force: true,
            })
            .expect("force-stopped");
    }

    /// The reaper's detach outcome has to reach the status stream, which is what
    /// a browser's toast is fed from. Everything before this seam is engine
    /// state no tab can see; a final dropped here leaves the spinner up until
    /// the busy timeout guesses at it, which is exactly the wrong answer for an
    /// operation that really did finish.
    #[tokio::test]
    async fn a_detach_outcome_reaches_the_web_status_stream() {
        let (_tmp, paths) = temp_paths();
        let mut engine = crate::test_support::bootstrap_test_engine(&paths).expect("engine");
        let (handle, ends) = build_actor_channels(&engine);
        let mut svc = EngineService::new(&engine, ends, ShutdownEcho::Silent);
        let mut statuses = handle.subscribe_status();

        let worktree = dux_core::test_scratch::ScratchDir::new();
        let now = chrono::Utc::now();
        engine.sessions.push(dux_core::model::AgentSession {
            id: "s1".to_string(),
            slot_tab_id: "s1-slot".to_string(),
            provider: dux_core::model::ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "feat".to_string(),
                    initial_branch: "feat".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.path().to_string_lossy().to_string(),
                },
            ),
        });
        engine.providers.insert(
            dux_core::ids::TabId::new("s1-slot"),
            dux_core::pty::PtyClient::spawn("cat", &[], worktree.path(), 24, 80, 1000)
                .expect("spawn provider"),
        );

        assert!(matches!(
            engine.begin_detach_session("s1"),
            dux_core::engine::DetachSessionOutcome::Started { .. }
        ));

        // The maintenance sweep is where the reaper runs on this surface.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let final_status = loop {
            svc.run_maintenance(&mut engine);
            if let Ok(status) = statuses.try_recv() {
                break status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the detach outcome never reached the status stream"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(final_status.key.as_deref(), Some("detach-agent:s1"));
        assert_eq!(final_status.tone, "info");
        assert!(
            final_status
                .message
                .contains("shut down and is now detached"),
            "msg: {}",
            final_status.message
        );
    }

    #[test]
    fn the_auto_reopen_log_line_counts_the_tabs() {
        assert_eq!(
            auto_reopen_log_line(1),
            "Auto-reopening 1 tab that was running when dux last exited..."
        );
        assert_eq!(
            auto_reopen_log_line(3),
            "Auto-reopening 3 tabs that were running when dux last exited..."
        );
    }

    /// `dux server` started with no config.toml, and the user then writes
    /// one by hand: a save from memory keeps what they wrote, changing only
    /// what memory changed.
    #[tokio::test]
    async fn a_config_written_by_hand_after_a_start_without_one_survives_a_save() {
        let (tmp, paths) = temp_paths();
        let _ = std::fs::remove_file(&paths.config_path);
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 31\n").unwrap();
        let mut env = std::collections::BTreeMap::new();
        env.insert("API".to_string(), "k".to_string());
        handle
            .apply_wire(WireCommand::PersistGlobalEnv { env, version: None })
            .await
            .expect("save");
        let after = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(after.contains("left_width_pct = 31"), "{after}");
        assert!(after.contains("API = \"k\""), "{after}");
    }

    /// a config-changing command that takes on a file saved in the
    /// raw editor adopts it into the engine, so it must adopt its
    /// `[server.auth]` into the auth layer too, as every reload path does.
    #[tokio::test]
    async fn a_command_adopting_the_disk_file_also_adopts_its_server_auth() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");
        let live = handle.live_limits().auth();
        assert_eq!(
            live.snapshot().config.blocked_addresses,
            Vec::<String>::new()
        );
        let edited = if opened.content.contains("blocked_addresses = []") {
            opened.content.replace(
                "blocked_addresses = []",
                "blocked_addresses = [\"203.0.113.7\"]",
            )
        } else {
            format!(
                "{}\n[server.auth]\nblocked_addresses = [\"203.0.113.7\"]\n",
                opened.content
            )
        };
        save_raw(&handle, edited)
            .await
            .expect("the raw save persists the file");
        let mut env = std::collections::BTreeMap::new();
        env.insert("API".to_string(), "k".to_string());
        handle
            .apply_wire(WireCommand::PersistGlobalEnv { env, version: None })
            .await
            .expect("the command adopts the file and applies");
        let after = handle.read_raw_config().await.expect("read").content;
        assert!(
            after.contains("203.0.113.7"),
            "the engine kept the edit: {after}"
        );
        assert_eq!(
            live.snapshot().config.blocked_addresses,
            ["203.0.113.7"],
            "the engine took the file on, but the auth layer still runs the old [server.auth]"
        );
    }

    /// A config-changing command over a file edited on disk first takes the
    /// file on, and that adoption is judged by the same start check the
    /// serving surface's reload uses: a file `dux server` refuses is not
    /// adopted, the command is refused saying why, and the running settings
    /// stay as they were. A problem only the terminal UI refuses does not stop
    /// `dux server` taking the file on.
    #[tokio::test]
    async fn a_file_the_serving_surface_refuses_is_never_adopted_by_a_command() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let randomized = || async {
            handle
                .bootstrap()
                .await
                .expect("bootstrap")
                .randomize_agent_names_by_default
        };
        let before = randomized().await;
        let opened = handle.read_raw_config().await.expect("read");
        let key = "enable_randomized_pet_name_by_default";
        assert!(opened.content.contains(&format!("{key} = {before}")));
        let flipped = opened.content.replace(
            &format!("{key} = {before}"),
            &format!("{key} = {}", !before),
        );
        let duplicate_projects = "\n[[projects]]\nid = \"same\"\npath = \"/tmp/dux-fixture-a\"\n\n\
                                  [[projects]]\nid = \"same\"\npath = \"/tmp/dux-fixture-b\"\n";
        save_raw(&handle, format!("{flipped}{duplicate_projects}"))
            .await
            .expect("the raw save persists the file");
        let env = || {
            let mut env = std::collections::BTreeMap::new();
            env.insert("API".to_string(), "k".to_string());
            WireCommand::PersistGlobalEnv { env, version: None }
        };
        let refused = handle.apply_wire(env()).await;
        let message = refused
            .expect_err("a file dux server refuses is not adopted")
            .to_string();
        assert!(message.contains("unchanged"), "{message}");
        assert!(message.contains("will not start"), "{message}");
        assert_eq!(randomized().await, before, "the running settings stay");

        // A problem only the terminal UI refuses: dux server takes it on.
        assert!(flipped.contains("\n[env]\n"), "{flipped}");
        save_raw(
            &handle,
            flipped.replacen("\n[env]\n", "\n[env]\nA = \"${\"\n", 1),
        )
        .await
        .expect("the raw save persists the file");
        handle
            .apply_wire(env())
            .await
            .expect("dux server adopts what only the terminal UI refuses");
        assert_eq!(randomized().await, !before);
    }

    /// `dux server`'s start (its bootstrap, then the listener plan with no
    /// `--bind` or `--port`) refuses exactly the files the one list of start
    /// checks says stop it, for every kind of problem the list knows.
    #[test]
    fn dux_server_refuses_exactly_what_the_start_checks_say() {
        for fixture in dux_core::start_check_fixtures::FIXTURES {
            let (_tmp, paths) = temp_paths();
            std::fs::write(&paths.config_path, fixture.text).unwrap();
            let refused = match crate::bootstrap::bootstrap_engine(&paths) {
                Err(_) => true,
                Ok(engine) => dux_core::config::resolve_server_plan(
                    &engine.config.server,
                    &dux_core::config::ServerCliOverrides::default(),
                    None,
                )
                .is_err(),
            };
            let listed = dux_core::config::start_problems_of(fixture.text)
                .iter()
                .any(|problem| problem.stops(dux_core::config::Surface::DuxServer));
            assert_eq!(refused, fixture.stops_dux_server, "{}: start", fixture.name);
            assert_eq!(
                listed, fixture.stops_dux_server,
                "{}: the list",
                fixture.name
            );
        }
    }

    // ── The raw editor's save carries proof of what it read ────────────────

    /// A password set with `dux config set` while a
    /// browser has the raw editor open must not be undone when that editor
    /// saves an unrelated change. The save carries the read's token, the file
    /// moved, so the save is refused as a conflict and nothing is written.
    #[tokio::test]
    async fn raw_editor_save_keeps_a_password_set_meanwhile() {
        let (tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");
        dux_core::config_keys::set_password(
            &paths.config_path,
            &dux_core::auth::Password::new("correct horse battery staple 77".to_string()),
            &[],
        )
        .expect("set password");
        let saved = handle
            .write_raw_config(
                opened
                    .content
                    .replace("left_width_pct = 20", "left_width_pct = 25"),
                Some(opened.token),
            )
            .await;
        assert!(matches!(saved, Err(RawWriteError::Changed(_))), "{saved:?}");
        let after = std::fs::read_to_string(&paths.config_path).unwrap();
        let auth = dux_core::config::auth_section_of(&after).expect("loads");
        assert!(
            auth.has_password(),
            "the password set meanwhile was erased by the raw editor save:\n{after}"
        );
    }

    /// A ban appended while the editor was open is kept the same way.
    #[tokio::test]
    async fn a_raw_save_never_undoes_a_ban_appended_meanwhile() {
        let (tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");
        dux_core::config_keys::append_blocked_address(
            &paths.config_path,
            "203.0.113.9".parse().unwrap(),
            10,
        )
        .unwrap();
        let saved = handle
            .write_raw_config(opened.content.clone(), Some(opened.token.clone()))
            .await;
        assert!(matches!(saved, Err(RawWriteError::Changed(_))), "{saved:?}");
        assert!(
            std::fs::read_to_string(&paths.config_path)
                .unwrap()
                .contains("203.0.113.9")
        );

        // Read again: the fresh token saves.
        let fresh = handle.read_raw_config().await.expect("read");
        assert_ne!(fresh.token, opened.token);
        handle
            .write_raw_config(
                fresh
                    .content
                    .replace("left_width_pct = 20", "left_width_pct = 25"),
                Some(fresh.token),
            )
            .await
            .expect("a save over what it read");
        let after = std::fs::read_to_string(&paths.config_path).unwrap();
        assert!(after.contains("left_width_pct = 25") && after.contains("203.0.113.9"));
    }

    /// The raw `config.toml` the browser's editor reads is read off the
    /// engine's loop: a read that never returns (here a pipe nobody writes to)
    /// must not keep the loop from answering, which every request goes through.
    #[tokio::test(flavor = "multi_thread")]
    async fn reading_the_raw_config_does_not_stop_the_engine_loop() {
        let (tmp, paths) = temp_paths();
        let dir = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir.path());
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // A pipe in the config file's place: opening it for reading waits for
        // a writer that is not there yet.
        std::fs::remove_file(&paths.config_path).unwrap();
        make_pipe(&paths.config_path);

        let opening = {
            let handle = handle.clone();
            tokio::spawn(async move { handle.read_raw_config().await })
        };
        // Let the read reach the engine and park there.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let answered =
            tokio::time::timeout(std::time::Duration::from_millis(500), handle.spine_json()).await;
        // A writer's open and close let the read come back, whichever way the
        // answer above went.
        std::fs::write(&paths.config_path, "").unwrap();
        let opened = opening.await.expect("the read task");
        assert!(
            answered.is_ok(),
            "the engine loop must answer while the raw config read waits"
        );
        opened.expect("the read of the file the pipe stands in for");
    }

    /// Reads of the raw `config.toml` against a disk that does not answer are
    /// made one at a time, so each new one does not start another thread that
    /// would hang beside the first: a read asked for while one is under way
    /// waits for it, then is read afresh.
    #[tokio::test(flavor = "multi_thread")]
    async fn raw_config_reads_against_a_disk_that_does_not_answer_wait_on_one_read() {
        let (tmp, paths) = temp_paths();
        let dir = dux_core::test_scratch::ScratchDir::new();
        write_start_dir_config(&paths, dir.path());
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);

        // A pipe in the config file's place: each open for reading waits for
        // a writer's open.
        std::fs::remove_file(&paths.config_path).unwrap();
        make_pipe(&paths.config_path);

        let first = {
            let handle = handle.clone();
            tokio::spawn(async move { handle.read_raw_config().await })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut second = {
            let handle = handle.clone();
            tokio::spawn(async move { handle.read_raw_config().await })
        };
        // Let both reads reach the engine and whatever opens them park on the pipe.
        std::thread::sleep(std::time::Duration::from_millis(200));
        // A writer's open lets every open parked on the pipe return. It does
        // not wait for a reader, so the test cannot hang on a pipe nobody reads.
        let release = |path: &std::path::Path| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                match rustix::fs::open(
                    path,
                    rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
                    rustix::fs::Mode::empty(),
                ) {
                    Ok(_writer) => return,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(error) => panic!("nothing reads the pipe: {error}"),
                }
            }
        };
        release(&paths.config_path);
        first
            .await
            .expect("the first read task")
            .expect("the first read");
        let second_early =
            tokio::time::timeout(std::time::Duration::from_millis(300), &mut second).await;
        // The second read opens the pipe again only now, so another writer's
        // open lets it return.
        if second_early.is_err() {
            release(&paths.config_path);
        }
        assert!(
            second_early.is_err(),
            "a read asked for while one was under way must wait for it, not open the file beside it"
        );
        second
            .await
            .expect("the second read task")
            .expect("the second read");
    }

    /// A raw config read whose caller went away while an earlier read was
    /// stalled is dropped at once, not held in the queue until that read ends.
    #[test]
    fn a_raw_config_read_whose_caller_left_is_dropped_from_the_queue() {
        let (_tmp, paths) = temp_paths();
        let reads = RawConfigReads::new(paths.config_path.clone());
        // A read is under way, so this request can only queue.
        reads
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reading = true;

        reads.read(&dux_core::config::Config::default(), dead_reply());

        assert!(
            reads
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .waiting
                .is_empty(),
            "a reply nobody is waiting on must not sit in the queue"
        );
    }

    /// A caller that goes away while it waits behind a stalled read is dropped
    /// from the wait, so the read that follows serves nobody and the file is
    /// not read again for it.
    #[test]
    fn a_raw_config_read_whose_caller_left_while_it_waited_is_dropped_from_the_wait() {
        let (_tmp, paths) = temp_paths();
        let reads = RawConfigReads::new(paths.config_path.clone());
        // A read is under way, so this request can only queue.
        reads
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reading = true;
        let (reply, answer) = oneshot::channel();
        reads.read(&dux_core::config::Config::default(), reply);
        // The caller goes away before the stalled read ends.
        drop(answer);

        let mut disk_reads = 0;
        drain_raw_reads(&reads.queue, |_| {
            disk_reads += 1;
            Ok(RawConfig {
                token: dux_core::config_write::read_token(None),
                content: String::new(),
            })
        });

        assert_eq!(
            disk_reads, 0,
            "nobody is left waiting, so the file must not be read again"
        );
        assert!(
            !reads
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reading,
            "the reading thread must stop rather than read for nobody"
        );
    }

    /// A read that panics must not leave the queue marked as reading, or every
    /// later raw config read queues behind a thread that is gone.
    #[test]
    fn a_raw_config_read_that_panics_does_not_block_later_reads() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let reads = RawConfigReads::new(paths.config_path.clone());
        // A caller that is still there, so the drain has a batch to read for.
        let (reply, _answer) = oneshot::channel();
        {
            let mut queue = reads
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            queue.reading = true;
            queue.waiting.push(reply);
        }

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drain_raw_reads(&reads.queue, |_| panic!("the file read blew up"));
        }));
        assert!(panicked.is_err(), "the test's own panic must have happened");
        assert!(
            !reads
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .reading,
            "a panicked read must clear the reading flag"
        );

        // And a later read is answered rather than waiting for that thread.
        let (reply, answer) = oneshot::channel();
        reads.read(&dux_core::config::Config::default(), reply);
        let read = answer.blocking_recv().expect("the later read is answered");
        assert!(read.is_ok(), "{read:?}");
    }

    /// A raw config read whose thread the OS refuses is answered with the
    /// reason, rather than taking the engine down or leaving the editor waiting.
    #[test]
    fn a_raw_config_read_whose_thread_cannot_start_is_answered_with_an_error() {
        let (_tmp, paths) = temp_paths();
        let reads = RawConfigReads {
            // More stack than the address space holds, so the OS refuses the thread.
            thread: || thread::Builder::new().stack_size(1 << 50),
            ..RawConfigReads::new(paths.config_path.clone())
        };
        let (reply, answer) = oneshot::channel();
        reads.read(&dux_core::config::Config::default(), reply);
        let answered = answer.blocking_recv().expect("the read must be answered");
        assert!(
            answered.is_err(),
            "a read that could not start must answer an error, got {answered:?}"
        );
    }

    /// While another writer holds the config file's lock, a raw save from the
    /// browser must not keep the engine loop from answering: typing into a
    /// terminal goes through that loop.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_raw_save_waiting_for_the_lock_does_not_stop_the_engine_loop() {
        let (tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let opened = handle.read_raw_config().await.expect("read");

        // Another writer holds the lock the save then waits for.
        let held = dux_core::config_write::ConfigFileLock::acquire(&paths.config_path)
            .expect("hold the config lock");
        let saving = {
            let handle = handle.clone();
            tokio::spawn(async move {
                handle
                    .write_raw_config(opened.content, Some(opened.token))
                    .await
            })
        };
        // Let the save reach the engine and start waiting on the lock.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let answered =
            tokio::time::timeout(std::time::Duration::from_millis(500), handle.spine_json()).await;
        assert!(
            answered.is_ok(),
            "the engine loop must answer while the save waits for the lock"
        );
        drop(held);
        let saved = saving.await.expect("the save task");
        assert!(saved.is_ok(), "{saved:?}");
    }

    /// The raw editor's guards judge the file as a start would load it, after
    /// the load migrations: a deprecated `[server] bind` that a start turns
    /// into `host = "0.0.0.0"` is the host changing, and is refused.
    #[tokio::test]
    async fn a_raw_save_cannot_change_the_host_through_a_deprecated_bind() {
        let (tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nhost = \"127.0.0.1\"\nport = 3890\n",
        )
        .unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let before = std::fs::read_to_string(&paths.config_path).unwrap();
        let saved = save_raw(&handle, "[server]\nbind = \"0.0.0.0:3890\"\n").await;
        match saved {
            Err(RawWriteError::Refused(reason)) => {
                assert!(reason.contains("host"), "{reason}");
            }
            other => panic!("a host change through a deprecated bind was saved: {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), before);
        // The same bind naming the host already in force is no change, and saves.
        save_raw(&handle, "[server]\nbind = \"127.0.0.1:3890\"\n")
            .await
            .expect("a bind equal to the running host and port is no host change");
    }

    /// The browser draws this sentence's backticked command as a chip by
    /// matching the whole text (`configApi.ts`); its test reads the same
    /// fixture, so a rewording here fails both until they move together.
    #[test]
    fn the_password_edit_refusal_is_the_sentence_the_browser_matches() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../dux-core/tests/fixtures/fixed_sentences_cross_language.json");
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let parsed: serde_json::Value = serde_json::from_str(&source).expect("valid JSON");
        assert_eq!(
            parsed["password_edit_refusal"]
                .as_str()
                .expect("a sentence"),
            PASSWORD_EDIT_REFUSAL
        );
    }

    /// A save that carries no proof of what it read is refused: the raw editor
    /// is its only client, and it always has one.
    #[tokio::test]
    async fn a_raw_save_with_no_token_is_refused() {
        let (tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let saved = handle
            .write_raw_config("[ui]\nleft_width_pct = 25\n".to_string(), None)
            .await;
        assert!(matches!(saved, Err(RawWriteError::NoToken(_))), "{saved:?}");
        assert!(
            std::fs::read_to_string(&paths.config_path)
                .unwrap()
                .contains("= 20")
        );
    }

    /// With no file yet, the token names that, and a save that finds a file
    /// written meanwhile is a conflict too.
    #[tokio::test]
    async fn a_raw_save_over_a_file_that_appeared_meanwhile_is_a_conflict() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let handle = crate::test_support::spawn_test_engine(engine, &tmp);
        let _ = std::fs::remove_file(&paths.config_path);
        let opened = handle.read_raw_config().await.expect("read");
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 31\n").unwrap();
        let saved = handle
            .write_raw_config(opened.content, Some(opened.token))
            .await;
        assert!(matches!(saved, Err(RawWriteError::Changed(_))), "{saved:?}");
        assert!(
            std::fs::read_to_string(&paths.config_path)
                .unwrap()
                .contains("= 31")
        );
    }

    #[tokio::test]
    async fn spawn_engine_thread_with_tick_shortens_request_round_trips() {
        let (tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let grace = crate::test_support::shutdown_grace_of(&engine);
        let (handle, join) = spawn_engine_thread_with_tick(engine, Duration::from_millis(2));
        crate::test_support::tie_engine_to(&tmp, &handle, join, grace);
        // Warm up the thread so thread-start latency is excluded from the loop check.
        let _ = handle.session_worktree("s1".to_string()).await;

        let started = Instant::now();
        for _ in 0..20 {
            let _ = handle.session_worktree("s1".to_string()).await;
        }
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "20 sequential round trips with a 2 ms tick should finish well below the 50 ms default \
             (took {:?})",
            started.elapsed()
        );
    }
}
