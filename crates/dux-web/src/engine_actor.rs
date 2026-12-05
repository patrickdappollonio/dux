//! The engine runs on its own thread, being `!Send`. Async code talks to it
//! through `EngineHandle`: requests over a bounded tokio mpsc, so the handle is
//! `Send + Sync` for axum state and a flooding client cannot grow the queue
//! without limit (see [`REQ_CHANNEL_CAPACITY`]); replies over tokio oneshots. The
//! engine thread `try_recv`s on a tick, so it also drains worker events and fires
//! the coarse spine-change, status and commit signals.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use dux_core::config::{
    server_bind_setting_names, server_log_file_setting_names, server_log_file_settings_changed,
    server_log_viewer_settings_changed,
};
use dux_core::config_reload_status::ConfigReloadOutcome;
use dux_core::engine::{
    Command, Engine, EventReaction, InFlightKey, ProjectPersistenceView, PrunedPtyKind,
};
use dux_core::ids::{TabId, TabIdRef};
use dux_core::model::TerminalOwner;
use dux_core::operations::{OperationKind, OperationView};
use dux_core::pty::{PtyClient, PtyViewerGuard};
use dux_core::status_text::StatusText;
use dux_core::statusline::{
    Generation, KeyedStatusController, KeyedWireStatus, QuietSurfaces, StatusScope, StatusTone,
};
use dux_core::wire::{WireCommand, WireCommandOutcome, WireStatus};
use dux_core::worker::{AgentLaunchKind, AgentLaunchRequest};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use crate::pty_owners::PtySizeOwners;
use crate::row_asker::RowAsker;
use dux_core::engine::RowChange;
use dux_core::pty_owners::OwnerRecord;

/// A PTY subscription: an RAII unsubscribe guard, an initial repaint snapshot,
/// and the live byte stream the caller forwards. Drop the guard to detach
/// immediately without waiting for the next PTY output.
/// (PTY bytes never travel through the request channel.)
pub type PtySubscription = (PtyViewerGuard, Vec<u8>, std::sync::mpsc::Receiver<Vec<u8>>);

/// Which half of the projects/sessions spine changed since the last tick. The
/// engine loop fingerprints the projected spine each tick and fires the matching
/// variant, which the web forwarder turns into a coarse `projects.changed` or
/// `sessions.changed` event and a pointer at the thin per-resource reads.
///
/// One coarse signal per side is intentional: the sessions side also covers
/// session lifecycle and status, the `working` hysteresis flag and the per-session
/// terminal list, which all live in the same projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpineChange {
    Projects,
    Sessions,
}

/// What the worktree manager's listing needs from the engine for one project:
/// the classification inputs, and every folder something dux started is still
/// running in (so such a row is shown busy rather than removable).
pub(crate) struct ProjectWorktreeInputs {
    pub(crate) project: dux_core::model::Project,
    pub(crate) paths: dux_core::config::DuxPaths,
    pub(crate) sessions: Vec<dux_core::model::AgentSession>,
    pub(crate) busy: Vec<dux_core::worktree_manager::BusyFolder>,
}

/// A request to follow a tab or terminal change as an operation, its id minted
/// before dispatch. The engine opens the record before making the change, so
/// nothing the change raises lands first, and fills `record` before replying.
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
/// follow it (which decides only the answer's shape). With no kind it is the
/// attachment policy alone, for a guarded change that keeps no record.
#[derive(Clone, Debug)]
pub(crate) struct Followed {
    pub(crate) kind: Option<OperationKind>,
    pub(crate) answered: bool,
    /// Go ahead even though somebody else is attached to what the change
    /// would end (`force_connected` on the route). Only that refusal is
    /// skipped; the reservation and every other check still run.
    pub(crate) force_connected: bool,
    /// With `force_connected`: go ahead only over these blockers
    /// ([`dux_core::attachments::Blocker::key`]), the ones the asking dialog
    /// showed. `None` goes ahead over everybody.
    pub(crate) accepted_connected: Option<std::collections::BTreeSet<String>>,
    /// The browser tab asking, exempt from its own attachments: its events
    /// connection, when the request named one from its own address (see
    /// `rest_common::exempt_requester`). `None` exempts nobody.
    pub(crate) requester: Option<String>,
}

/// Why the engine refused a dispatched change: its sentence, and, when the
/// refusal was that somebody else is attached to what the change would end,
/// who (see [`dux_core::attachments`]).
#[derive(Debug)]
pub(crate) struct WireError {
    pub(crate) message: String,
    pub(crate) attached: Option<Vec<dux_core::attachments::Blocker>>,
    pub(crate) internal: bool,
}

impl From<String> for WireError {
    fn from(message: String) -> Self {
        Self {
            message,
            attached: None,
            internal: false,
        }
    }
}

/// What a route says when a followed change came back without its record,
/// which the engine sets before replying: something broke in between.
pub const MISSING_OPERATION_RECORD: &str =
    "the change was made, but its operation record did not come back with the reply";

/// Everything the pull-request reference resolver reads from the engine.
pub(crate) struct PullRequestResolutionInputs {
    pub(crate) projects: Vec<dux_core::model::Project>,
    pub(crate) policy: dux_core::gh::GithubHostPolicy,
    /// Each signed-in host's git protocol, for the clone address.
    pub(crate) protocols: std::collections::BTreeMap<String, dux_core::gh::GitProtocol>,
    /// The program the pull request lookup runs: `gh`, or a test's stand-in.
    pub(crate) gh_program: std::ffi::OsString,
    pub(crate) gh_available: bool,
    /// Where managed worktrees live, which decides what name a review copy
    /// can take.
    pub(crate) worktrees_root: std::path::PathBuf,
}

/// One unit of work for the engine thread.
pub(crate) enum EngineRequest {
    ApplyWire(
        WireCommand,
        oneshot::Sender<Result<WireCommandOutcome, WireError>>,
        /// Audience for any statuses this command mints. The actor sets
        /// `engine.current_origin` to this for the duration of `apply_wire` and
        /// resets it to [`StatusScope::All`] after, so a web operation's toasts
        /// reach only the originating connection. `All` is the broadcast default.
        StatusScope,
        /// Set for a change a route covers with an operation record: dispatched
        /// through [`dux_core::engine::Engine::apply_wire_operation`] (the reply
        /// carries the record's id) when the client follows it, otherwise through
        /// [`dux_core::engine::Engine::apply_wire_recorded`] with the plain reply.
        Option<Followed>,
        /// Who the command is judged as when it would change a driven row.
        RowAsker,
    ),
    /// Reload `config.toml` after dux wrote it itself, as `ApplyWire` with
    /// `ReloadConfig` does, but as dux's own reload, which is not announced.
    ReloadAfterOwnConfigWrite(oneshot::Sender<Result<WireCommandOutcome, WireError>>),
    /// Save one project setting (one of the four `UpdateProject*` commands)
    /// through the project-persistence worker the terminal UI saves the same
    /// settings through, and answer only once the write has completed and
    /// `config.toml` was updated after it. See [`PendingProjectSave`].
    SaveProjectSetting(
        WireCommand,
        StatusScope,
        oneshot::Sender<Result<(), ProjectSaveFailure>>,
    ),
    /// A status from a non-engine producer (the changed-files `ChangesService`)
    /// to broadcast through the shared status controller so it auto-clears and
    /// reaches every client, exactly like engine-originated statuses.
    EmitStatus(WireStatus),
    /// Dismiss a keyed status without replacing it. A clear is a legal final for an
    /// operation whose success is already on screen, such as rendered release notes.
    /// Errors still post a real final on the same key.
    ClearStatus(String),
    /// Hand over the warning and the error that were raised while no browser was
    /// connected, and forget them. Asked once by each `/ws/events` connection as
    /// it joins, so the FIRST page to open learns what went wrong while nobody
    /// was looking and no later one is told again. See
    /// `dux_core::statusline::KeyedStatusController::take_late_finals`.
    TakeLateStatusFinals(oneshot::Sender<Vec<KeyedWireStatus>>),
    /// How many of those are waiting right now, without taking them. The
    /// observability read behind the same rule: it answers "is there bad news
    /// nobody has been told yet", which a take cannot be used to ask because
    /// asking would be the telling.
    LateStatusFinalsWaiting(oneshot::Sender<usize>),
    /// Subscribe to a tab's PTY, launching it when dormant. The flag says
    /// whether the pane opening it is on screen: only a pane on screen counts
    /// as looking at the tab (see [`note_tab_looked_at`]). The asker is the
    /// page the socket names: a launch is a change to the tab's row.
    SubscribePty(
        String,
        PaneVisibility,
        RowAsker,
        oneshot::Sender<Result<PtySubscription, String>>,
    ),
    /// A pane that was mounted off screen came on screen: the same "looking at
    /// it" a subscribe from a pane on screen is, for a tab already subscribed.
    /// Fire-and-forget; an id that names no agent tab is a no-op.
    PtyShown(String),
    WritePty(String, Vec<u8>),
    /// Resize a PTY: id, rows, cols, and the apply-order seq the owners lock
    /// stamped. The seq travels because this resize applies whenever the queue is
    /// drained while the terminal UI applies its own the moment it claims them; the
    /// apply site offers it to `PtySizeOwners::accept_grid_apply`, which drops a
    /// resize a newer claim's geometry has overtaken.
    ResizePty(String, u16, u16, u64),
    /// Read a live PTY's current grid as `(rows, cols)`, replying `None` when the
    /// id names nothing running. The PTY socket asks once per attach so the
    /// `connected` handshake can tell an arriving viewer what geometry the child
    /// is actually drawing for.
    PtyGridSize(String, oneshot::Sender<Option<(u16, u16)>>),
    /// A "user is looking at this tab" ping from a foregrounded, input-owning
    /// browser terminal. Fire-and-forget, and routed so continuous viewing keeps a
    /// tab's attention flag down without typing. The engine self-gates on the id
    /// naming a real tab, so a stale id is a harmless no-op.
    NoteViewed(String),
    /// Subscribe to an existing companion terminal (no launch; replies immediately).
    SubscribeTerminal(String, oneshot::Sender<Result<PtySubscription, String>>),
    /// Create a companion terminal for a session, replying `(terminal_id, label)`.
    CreateTerminal(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), String>>,
    ),
    /// Create a project terminal for a project (a plain shell at the project's
    /// repo root with no agent attached), replying `(terminal_id, label)`.
    CreateProjectTerminal(
        String,
        Option<OperationTicket>,
        oneshot::Sender<Result<(String, String), String>>,
    ),
    /// Create a standalone terminal (a plain shell in the user's home directory,
    /// owned by neither an agent nor a project), replying `(terminal_id, label)`.
    /// Carries no owner id, because there is no owner to name.
    CreateStandaloneTerminal(
        Option<OperationTicket>,
        oneshot::Sender<Result<(String, String), String>>,
    ),
    /// Add a terminal as the last tab of a row of project or standalone
    /// terminals, by row id, replying `(terminal_id, label)`. It opens where a
    /// new row of that kind opens, with the same environment.
    CreateTerminalRowTab(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), String>>,
    ),
    /// The id of the row a project or standalone terminal is a tab of, `None`
    /// for an agent's terminal and an unknown id.
    TerminalRowOf(String, oneshot::Sender<Option<String>>),
    /// Whether a row of project or standalone terminals with this id is open.
    TerminalRowOpen(String, oneshot::Sender<bool>),
    /// Resolve the owner of a companion terminal, or `None` for an unknown id. Lets
    /// the nested PTY sockets and terminal REST routes enforce that a `:tid` belongs
    /// to its path owner before subscribing to or deleting it, which
    /// `SubscribeTerminal` and `DeleteTerminal` do not check on their own.
    TerminalOwnerOf(String, oneshot::Sender<Option<TerminalOwner>>),
    /// A terminal's owner paired with the absolute directory it was spawned in, the
    /// root a terminal-rooted editor serves from. Both halves in one call because
    /// the caller answers one question with them, whether this address may serve
    /// this terminal and from where, and asking twice could straddle two moments.
    /// Only the home-collapsed display label travels the wire elsewhere.
    TerminalRoot(
        String,
        oneshot::Sender<Option<(TerminalOwner, std::path::PathBuf)>>,
    ),
    /// Create an extra tab for a session running the given provider (or the
    /// session's project default when `None`), replying `(tab_id, provider)`. The
    /// launch is fire-and-forget (async worker); the id returns synchronously so
    /// the REST handler can echo it and the client can attach.
    CreateAgentTab(
        String,
        Option<String>,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(String, String), String>>,
    ),
    /// Start a dormant tab explicitly, the press on its start card. The one launch
    /// path that gets past a recorded failure verdict, and dispatching the launch
    /// is what clears that verdict, so the pane mounting behind the card attaches
    /// to a launch in flight rather than starting a second. Already running is `Ok`.
    StartAgentTab(
        String,
        Option<OperationTicket>,
        RowAsker,
        oneshot::Sender<Result<(), String>>,
    ),
    /// Ask whether the asker may make a change the web layer carries out by
    /// itself (a file write, a git change): `Err` is the refusal's sentence,
    /// `Ok` the folders a write must still be checked against.
    AdmitRowChange(
        RowChange,
        RowAsker,
        oneshot::Sender<Result<dux_core::engine::DrivenFolders, String>>,
    ),
    /// Resolve the owning session id of an EXTRA tab (instant lookup), or
    /// `None` when the tab id is unknown or names a session's first tab, whose
    /// owner is resolved from that session's slot pointer rather than looked up.
    /// Lets the tab PTY socket and tab REST routes enforce that a `:tab` belongs
    /// to its path `:id`.
    TabSession(String, oneshot::Sender<Option<String>>),
    /// Resolve an agent's session-slot tab id (the id its first tab's PTY is
    /// keyed by), or `None` when the session id names no agent. The HTTP and
    /// socket layers are handed bare path segments, so this is how they ask the
    /// one resolver instead of assuming the slot tab id is the session id.
    SlotTabId(String, oneshot::Sender<Option<String>>),
    /// Run the create-agent branch preflight for `(project_id, name)`: does a new
    /// agent of that name start fresh or attach to an existing branch? Runs a git
    /// subprocess on the engine thread. `None` means the project is unknown.
    CreateAgentBranchPlan(
        String,
        String,
        oneshot::Sender<Option<dux_core::git::CreateAgentBranchPlan>>,
    ),
    /// Resolve a session's worktree path (instant lookup; diff I/O happens
    /// off-thread in the server handler).
    SessionWorktree(String, oneshot::Sender<Option<String>>),
    /// What the delete dialog needs in order to ask git about the branch it is
    /// offering to remove (instant lookup; the `rev-list` runs off-thread in
    /// the handler). `None` for a standalone agent, which has no branch, and
    /// for an orphaned session, whose project record is gone.
    SessionBranchDeleteInputs(
        String,
        oneshot::Sender<Option<dux_core::engine::BranchDeleteInputs>>,
    ),
    /// Where the rename dialog asks whether the agent's branch was pushed: its
    /// worktree and branch (instant lookup; the git read runs off-thread in the
    /// handler). `None` for a standalone agent, which has no branch.
    RenamePushedProbe(String, oneshot::Sender<Option<(String, String)>>),
    /// A standalone agent's folder and whether dux created it (instant lookup;
    /// the file count runs off-thread in the handler).
    StandaloneFolder(String, oneshot::Sender<StandaloneFolderAnswer>),
    /// What the name step needs to answer whether a create in a new folder
    /// would refuse a name (instant; the filesystem is asked off-thread in
    /// the handler).
    NewFolderLookup(
        String,
        oneshot::Sender<dux_core::agent_job::NewFolderLookup>,
    ),
    /// What git dux may do for one agent in one round trip: the directory, whether
    /// the changes panel works, and whether the branch features exist there. Asking
    /// separately would let a caller act on half an answer. Asking also refreshes a
    /// standalone folder's verdict off-thread. `None` means the session is unknown.
    SessionGitAccess(
        String,
        oneshot::Sender<Option<dux_core::engine::SessionGitAccess>>,
    ),
    /// Managed working-copy paths and current verdicts for the given session ids.
    ManagedWorkingCopies(
        Vec<String>,
        oneshot::Sender<Vec<(String, std::path::PathBuf, dux_core::git::FolderRepoStatus)>>,
    ),
    /// Record an existence-check verdict for a managed working copy.
    RecordManagedWorktreeStatus(
        String,
        dux_core::git::FolderRepoStatus,
        oneshot::Sender<bool>,
    ),
    /// The sentence a route owes before it touches an agent's directory, or
    /// `None` when the directory is there. The one question every door onto that
    /// directory asks, so none of them answers with a bare ENOENT.
    SessionMissingDirectoryReason(String, oneshot::Sender<Option<String>>),
    /// What a changed-files read answered for one agent: `None` for a success,
    /// `Some(message)` for a failure. The ENGINE owns the streak and the
    /// sentences, and queues whatever status it owes on its own worker lane, so
    /// the terminal UI sees the same warning this browser does.
    NoteChangedFilesOutcome(String, dux_core::changes_status::ReadOutcome),
    /// Branches a delete dialog's offer found in an agent's HEAD reflog that
    /// its recorded list did not have, for the delete that follows to decide
    /// over too.
    RecordOfferedBranches(String, Vec<dux_core::branch_history::SeenBranch>),
    /// A status a web-side producer owes to BOTH surfaces, put onto the
    /// engine's own worker lane rather than straight onto the web's broadcast.
    /// [`EngineRequest::EmitStatus`] is the web-only door; this one is for a
    /// fact about the process (a background worker that died and came back)
    /// that the terminal UI is owed too.
    PostStatus(dux_core::engine::StatusUpdate),
    /// The runtime PTY key a pane's addressed id names, resolving the bare
    /// per-agent spelling of a slot tab the way the agent PTY socket does.
    /// `None` when nothing answers to the id.
    PtyKeyForPaneId(String, oneshot::Sender<Option<String>>),
    /// Where a file dropped onto the pane showing this pty id should be saved.
    /// The pty id may be a terminal, an agent's first tab, or an extra tab; the
    /// engine resolves all three. A terminal answers with a PLAN rather
    /// than a path, so the live-directory probe (a `/proc` read, or a kernel query on
    /// macOS) happens on a blocking pool and never on this thread.
    FileDropDestination(
        String,
        oneshot::Sender<Option<dux_core::file_drop::FileDropDestination>>,
    ),
    /// Where a file dropped onto the editor's file tree should be saved: the
    /// root-relative directory dropped on, inside that editor's root (an agent's
    /// worktree, or a terminal's spawn directory). The directory travels
    /// unvalidated; its guards live beside the walk that opens it.
    FileDropTreeDestination(
        String,
        String,
        oneshot::Sender<Option<dux_core::file_drop::FileDropDestination>>,
    ),
    /// The agent pane a drop on this pty id could affect: its session id and its
    /// worktree. `None` when there is no agent behind the pane (a terminal owned
    /// by a project or by nothing). Ownership only: whether the file actually
    /// landed inside that worktree is checked on the FINAL path, off this
    /// thread.
    FileDropRefreshTarget(
        String,
        oneshot::Sender<Option<(String, std::path::PathBuf)>>,
    ),
    /// Resolve a project's repo-root path (instant lookup). Lets the project
    /// terminal routes and the project-nested PTY socket 404 an unknown project
    /// before acting, mirroring how `SessionWorktree` gates the session routes.
    ProjectPath(String, oneshot::Sender<Option<String>>),
    /// Snapshot the live process trees the resource monitor should sample: every
    /// live agent tab and companion terminal, each with its spine id and root
    /// pid. Instant map iteration only: the blocking sysinfo walk runs off both
    /// the engine thread and the reactor, in [`crate::resource_routes::ResourceService`].
    ResourceTargets(oneshot::Sender<Vec<dux_core::worker::ResourceTarget>>),
    /// Snapshot the build-/config-static bootstrap projection (providers, macros,
    /// palette commands, welcome tips, version, `ui.*` flags, gh availability,
    /// global env) served by `GET /api/v1/bootstrap`. Instant clone off engine
    /// state; refetched by the client on a `config.changed` event.
    Bootstrap(oneshot::Sender<dux_core::viewmodel::BootstrapView>),
    /// Snapshot the running providers configuration, shipped defaults, usage,
    /// and save version for `GET /api/v1/providers`.
    Providers(oneshot::Sender<dux_core::viewmodel::ProvidersView>),
    /// Snapshot the spine behind the thin per-resource reads: an instant clone off
    /// engine state, refetched by a client on a change event. The hot whole-spine
    /// read uses [`EngineRequest::SpineJson`] and its cached serialization instead.
    Spine(oneshot::Sender<dux_core::viewmodel::SpineView>),
    /// The pre-serialized whole-spine JSON for `GET /api/v1/workspace`, served from
    /// the loop's cache, which is rebuilt only when the spine changes. The `rev` is
    /// serialized into that cache, so a fetched body and a pushed frame are the
    /// same bytes. Handled inline in the loop, because the cache is loop-local.
    SpineJson(oneshot::Sender<String>),
    /// Project only the requested session for `GET /api/v1/sessions/:id`, together
    /// with that session's terminals, which the thin read nests: fetching both here
    /// keeps it to one round trip and one consistent snapshot. `None` for an
    /// unknown id, which the handler turns into a 404.
    Session(
        String,
        oneshot::Sender<
            Option<(
                dux_core::viewmodel::SessionView,
                Vec<dux_core::viewmodel::TerminalView>,
            )>,
        >,
    ),
    /// Resolve the session id produced by a create op (the opaque id returned in
    /// `WireCommandOutcome.created_op_id`). Lets the REST create handler poll for
    /// ITS exact new session instead of a racy set-difference. `None` while the
    /// create is still in flight or the entry has expired.
    CreatedSessionForOp(String, oneshot::Sender<Option<String>>),
    /// Pin a pull request to a session from a raw typed reference. Dispatches
    /// [`dux_core::engine::Engine::dispatch_attach_pull_request`], which mints the
    /// one keyed op spanning resolve and attach and spawns the gh lookup worker;
    /// the reply carries that op id. The handler arm broadcasts the pending busy
    /// and `process_worker_event` resolves the final, both on the status stream.
    AttachPullRequest(
        String,
        String,
        StatusScope,
        oneshot::Sender<Result<OperationView, String>>,
    ),
    /// The branch list behind the Pull requests views: every branch the
    /// agent's worktree has been on, with its pull requests. Read-only.
    PullRequestBranches(
        String,
        oneshot::Sender<Result<dux_core::viewmodel::PrBranchesView, String>>,
    ),
    /// Bump and return the next monotonic changed-files revision for a session
    /// (one actor round-trip over the engine's single SQLite connection). The
    /// `ChangesService` calls this at each detected change; the counter is
    /// persisted, so it never resets across restarts.
    NextChangesRev(String, oneshot::Sender<u64>),
    /// The configured preferred editor name (`config.editor.default`, e.g.
    /// "cursor"/"vscode"/"zed"). Instant clone; the detect + launch I/O for the
    /// "open in editor" action runs off-thread in the server handler.
    EditorDefault(oneshot::Sender<String>),
    /// Resolve the directory the add-project picker opens at from
    /// `defaults.start_directory` in the live config, so a reload changes the answer
    /// and a raw save that has not been reloaded does not. An instant clone; the
    /// filesystem listing runs off-thread in the browse handler.
    BrowseStartDir(oneshot::Sender<String>),
    /// Snapshot what the New standalone agent picker's project shortcuts are
    /// built from: the projects and every agent's directory. An instant clone;
    /// the rows read the filesystem and are built off-thread in the handler.
    StandaloneShortcutInputs(oneshot::Sender<dux_core::standalone_shortcuts::ShortcutInputs>),
    /// Ask the engine to recompute a worktree's changed-files lists after an HTTP
    /// git mutation. Fire-and-forget: the engine spawns its refresh worker and the
    /// result flows back through the normal `ChangedFilesReady` path.
    RefreshChangedFiles(String),
    /// Snapshot the inputs for classifying a project's managed worktrees: the
    /// project, the dux paths, and the current sessions. Instant clones, because the
    /// classification shells to git and runs off-thread in the server handler.
    /// `None` when the project id is unknown.
    ProjectWorktreeInputs(String, oneshot::Sender<Option<ProjectWorktreeInputs>>),
    /// The refusal a wire command would meet at admission now, holding
    /// nothing, so a route answers it before running slow checks. An in-memory
    /// read.
    WireAdmissionRefusal(Box<WireCommand>, oneshot::Sender<Option<String>>),
    /// Decide a worktree-manager removal against the engine's LIVE state and
    /// announce it, `None` when the project id is unknown. The slow part (the
    /// wait for operations in the worktree, then git) is the admitted ticket's,
    /// run by the handler off-thread.
    AdmitManagerRemoval {
        project_id: String,
        path: std::path::PathBuf,
        branch: dux_core::worktree_manager::BranchRemoval,
        reply: oneshot::Sender<Option<dux_core::worktree_manager::RemovalAdmission>>,
    },
    /// Admit a Delete folder request for a left-over worktree folder against
    /// live state (see `Engine::admit_leftover_removal`); the admitted
    /// ticket's checks and the delete run in the handler, off-thread.
    AdmitLeftoverRemoval {
        project_id: String,
        path: std::path::PathBuf,
        delete_branches: Vec<String>,
        reply: oneshot::Sender<Option<dux_core::leftover_folders::LeftoverAdmission>>,
    },
    /// What stands in the way of deleting or moving `path` and everything
    /// under it (see `Engine::destructive_check`); the caller evaluates the
    /// blocking part off the engine loop.
    DestructiveCheck(
        std::path::PathBuf,
        oneshot::Sender<dux_core::engine::DestructiveCheck>,
    ),
    /// Everything the pull-request reference resolver needs: the live project list
    /// and the GitHub host policy. Instant clones, because reading a project's
    /// configured address shells to git and must not run on the engine loop or the
    /// async reactor. Fetched per request, never cached: the answer changes when an
    /// address is edited, when git's rewrite configuration changes, and when a
    /// project's path moves under the same id.
    PullRequestResolutionInputs(oneshot::Sender<PullRequestResolutionInputs>),
    /// Resolve a session's startup-command-log context: `(dux paths, project_id)`
    /// for the session, so a GET handler can list/read its startup-command logs
    /// off-thread. `None` when the session id is unknown. Instant clone off engine
    /// state, mirroring [`EngineRequest::ProjectWorktreeInputs`].
    SessionStartupLogContext(
        String,
        oneshot::Sender<Option<(dux_core::config::DuxPaths, String)>>,
    ),
    /// Resolve a PROJECT's startup-command-log context: the dux paths, once the
    /// project id is confirmed to exist. The project id is the log directory key
    /// itself, so nothing else needs resolving. `None` when the project id is
    /// unknown, which is what makes the GET 404 instead of reporting an empty
    /// listing for a project that was never registered.
    ProjectStartupLogContext(String, oneshot::Sender<Option<dux_core::config::DuxPaths>>),
    /// Read the raw `config.toml` text for the config editor: the file verbatim, or
    /// a plain render of the running config when the file does not exist yet. Any
    /// other read error is an `Err`, so the editor refuses to open rather than let
    /// the user save a blank default over their real config.
    ReadRawConfig(oneshot::Sender<Result<RawConfig, String>>),
    /// Validate and write raw `config.toml` text: parse as a `Config`, flush any
    /// pending managed writes so they cannot clobber it, then write the file
    /// atomically and verbatim. The caller adopts the change through a config
    /// reload. `Err(message)` for a parse or IO failure.
    WriteRawConfig(
        String,
        Option<String>,
        oneshot::Sender<Result<(), RawWriteError>>,
    ),
    /// Read everything `dux_core::first_load::plan` needs in one round trip: the
    /// last-seen version, the running display version, the `[ui]` suppression flags,
    /// and the state root the release-notes cache lives under. One trip so the
    /// resolver never touches the store, of which the engine is the single reader.
    FirstLoadInputs(oneshot::Sender<FirstLoadInputs>),
    /// Record the running version as seen. Routed through the engine because it owns
    /// the one `SessionStore` handle, which is also what makes dismissal shared: the
    /// TUI reads the same row.
    MarkVersionSeen(String, oneshot::Sender<Result<(), String>>),
    /// Gracefully wind down every running PTY (SIGTERM the children so CLIs can
    /// save state for a later resume), then stop the engine thread. Replies once
    /// the wind-down completes so the server can finish exiting.
    Shutdown(oneshot::Sender<()>),
}

/// Resolve the live PTY for an id, which may name either an agent provider
/// (keyed by `session_id`) or a companion terminal (keyed by `terminal_id`).
/// This unifies the write/resize path so the same input/resize routing serves
/// both agents and terminals via whichever id the connection is subscribed to.
fn pty_for<'a>(engine: &'a Engine, id: &str) -> Option<&'a PtyClient> {
    // The id's kind is exactly what this lookup decides, so it arrives as a plain
    // string and is named per probe rather than up front.
    engine
        .providers
        .get(TabIdRef::new(id))
        .or_else(|| engine.companion_terminals.get(id).map(|t| &t.client))
}

const TICK: Duration = Duration::from_millis(50);

/// Consider running the spine fingerprint check every Nth tick rather than every
/// tick. [`SpineCheck::maybe_check`] gates it further on the change signals, so an
/// interval with no mutation, no streaming transition and no backstop does no work.
const SPINE_CHECK_TICK_INTERVAL: u32 = 5;

/// Every ~40 ticks (~2s), run an unconditional spine fingerprint comparison so
/// mutations that do not bump `mutation_version` are still published.
const SPINE_BACKSTOP_TICK_INTERVAL: u32 = 40;

/// Per-iteration control for [`run_engine_loop`], checked at the top of every outer
/// iteration: `Continue` runs another tick, `Exit` returns the engine to the caller.
/// The flip's status screen drives this; the dedicated-thread path always answers
/// `Continue` and exits only on the `Shutdown` request.
pub(crate) enum LoopControl {
    Continue,
    Exit,
}

/// The loop-side ends of the actor channels, owned by [`run_engine_loop`], with
/// [`EngineHandle`] holding the caller-facing ends. The dedicated-thread path
/// and the in-process flip build the channels once and run the same loop body.
pub(crate) struct ActorLoopEnds {
    req_rx: mpsc::Receiver<EngineRequest>,
    status_tx: broadcast::Sender<WireStatus>,
    status_clear_tx: broadcast::Sender<Option<String>>,
    status_snapshot_tx: watch::Sender<Vec<KeyedWireStatus>>,
    /// The same counter as [`EngineHandle::events_watchers`].
    events_watchers: Arc<AtomicUsize>,
    /// Fires `()` once per successful config reload so the web layer can emit a
    /// `config.changed` event on its event bus (clients then refetch
    /// `/api/v1/bootstrap`). Broadcast: the web forwarder is the only listener,
    /// but a broadcast keeps the send a cheap fire-and-forget with no receiver.
    config_reload_tx: broadcast::Sender<()>,
    /// Fires a [`SpineChange`] whenever the projected projects or sessions portion
    /// of the spine changes, staying a value-less signal: the document travels on
    /// `workspace_tx`. A broadcast, though the web forwarder is the only listener,
    /// so the send stays a cheap fire-and-forget with no receiver.
    spine_change_tx: broadcast::Sender<SpineChange>,
    /// Publishes the whole workspace document each time the loop rebuilds its cached
    /// serialization, so `/ws/events` connections are pushed it instead of each
    /// refetching. A `watch` rather than a broadcast: it coalesces, so a slow
    /// connection sees only the latest document; it has no `Lagged` to recover from;
    /// and its current value is the replay a new subscriber needs. `None` only
    /// before the loop built its first document, which a replay never sends.
    workspace_tx: watch::Sender<Option<Arc<WorkspaceDoc>>>,
    /// Shared with the caller-facing [`EngineHandle`] and every PTY forwarder.
    /// The inline `Shutdown` request trips this so forwarders exit promptly even
    /// before the engine drop disconnects their channels.
    shutdown_flag: Arc<AtomicBool>,
    /// The same limits as [`EngineHandle::live_limits`]: each successful reload
    /// stores its `[server]` values here so the routes read them next request.
    live_limits: Arc<LiveServerLimits>,
    /// The same registry as [`EngineHandle::pty_input_owners`]: the loop reads
    /// it every spine check to overlay the current input owners onto the
    /// projected spine, so an ownership flip moves the sessions fingerprint and
    /// fires `sessions.changed` like any other spine mutation.
    pty_input_owners: Arc<PtySizeOwners>,
    /// The serve's live Tailscale-mode handle, filled by the serve path once its
    /// loop exists. The reload arm uses it to apply a changed
    /// `[server] tailscale` to the running listener; empty means nothing is
    /// serving and the reload only saved the value.
    tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>>,
    tick: Duration,
}

/// Extract the reloaded `Config` from a reload follow-up reaction, consuming it.
/// The engine returns `ApplyReloadedConfig` bare, or folded into a `Multi` when
/// config-mutating commands were deferred during the reload, and both must be
/// handled or the config-reload and server-restart warning stop firing. `None` for
/// any reaction that neither is nor wraps one.
fn take_apply_reloaded_config(reaction: EventReaction) -> Option<Box<dux_core::config::Config>> {
    match reaction {
        EventReaction::ApplyReloadedConfig(config) => Some(config),
        EventReaction::Multi(reactions) => {
            reactions.into_iter().find_map(take_apply_reloaded_config)
        }
        _ => None,
    }
}

/// What a `ConfigAdopted` reaction (bare or inside a `Multi`) carries: the
/// config it replaced, whether the GitHub integration was on before, and what
/// failed.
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

/// The warning a reload owes the user about `[server]` settings it could not make
/// live, or `None` when nothing startup-bound moved. Independent sentences,
/// because the sets are read at different moments. The background server's bind
/// sentence names its own remedy. The console sentence names `dux server`, which
/// alone prints the console to a terminal. The log viewer sentence is the
/// flip's alone: anywhere else the next flip reads the new value anyway.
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

/// Bound on the engine request channel: a burst buffer, not a steady-state queue,
/// since the engine drains the whole channel every `TICK`. The cap exists so a
/// flooding client cannot grow the queue without limit, and stays a const rather
/// than user config because it is an internal safety ceiling.
///
/// Reply-bearing sends apply backpressure when it is full; fire-and-forget sends
/// use `try_send` and drop, which is accepted shedding at this depth because both
/// kinds heal. A dropped keystroke is one the user watches not appear and retypes,
/// and a dropped resize is recovered by the grid handshake, which re-reads the
/// authoritative geometry on the next attach or bounce.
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
    },
}

/// The `[server]` limits a running listener can adopt from a config reload. These
/// are plain scalars the routes and socket handlers read per request, so the actor
/// stores reloaded values here and the next request honors them.
///
/// Everything else under `[server]` is frozen when the listener binds or when
/// `dux server` builds its console, and is reported by
/// [`server_restart_warning_copy`] instead. Seeded from the router's own bind-time
/// values in `build_app`, because a serve path may pass something other than the
/// engine's config.
#[derive(Debug, Default)]
pub struct LiveServerLimits {
    search_index_max_files: AtomicUsize,
    access_log: AtomicBool,
    pty_send_timeout_seconds: AtomicUsize,
    heartbeat_deadline_seconds: AtomicUsize,
    /// `[server] presence_grace_seconds`, read as each terminal socket closes.
    presence_grace_seconds: std::sync::atomic::AtomicU64,
    /// `[server] allowed_hosts`, which the Host guard reads per request, so a
    /// reload that edits the list applies to the running listener.
    allowed_hosts: crate::host_guard::LiveHostNames,
    /// `[server.auth]`, which the auth layer reads per request. Every reload
    /// path adopts it here (see [`Self::store_from`]), so the password, the
    /// blocklist and every limit apply to the running server with no restart.
    auth: Arc<crate::auth::LiveAuth>,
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

    /// Whether the per-request access log is on. The middleware still requires a
    /// console that records (`dux server`'s or the flip's), so a noop console
    /// emits nothing.
    pub fn access_log(&self) -> bool {
        self.access_log.load(Ordering::Relaxed)
    }

    pub(crate) fn set_access_log(&self, value: crate::server::AccessLog) {
        self.access_log
            .store(value == crate::server::AccessLog::On, Ordering::Relaxed);
    }

    /// Deadline on one of a PTY socket's opening sends, in seconds, read when a
    /// socket opens so a reload applies to the next connection rather than to the
    /// ones already attached. Stored as dux uses it (see
    /// `config_effective::effective_pty_send_timeout_seconds`), so `0` only ever
    /// means not seeded yet, and the caller falls back to the compiled default,
    /// because no bound at all is the one answer this must never give.
    pub fn pty_send_timeout_seconds(&self) -> usize {
        self.pty_send_timeout_seconds.load(Ordering::Relaxed)
    }

    pub(crate) fn set_pty_send_timeout_seconds(&self, value: usize) {
        self.pty_send_timeout_seconds
            .store(value, Ordering::Relaxed);
    }

    /// How long a browser waits for the server's answer to one beat before treating
    /// the socket as half-open and reconnecting. Nothing on the server times itself
    /// by this; it is read so a send that answers a beat cannot outlive the window
    /// the client waits in. Stored as the browser uses it (see
    /// `config_effective::effective_heartbeat_deadline_seconds`), so `0` only ever
    /// means not seeded yet, and the caller falls back to the compiled default.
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

    /// Adopt every value from a reloaded `[server]` section. `source` is the
    /// text it was read from, when there is one (see [`crate::auth::LiveAuth::store`]).
    pub fn store_from(&self, server: &dux_core::config::ServerConfig, source: Option<&str>) {
        self.set_search_index_max_files(server.search_index_max_files);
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
/// and the loop-side [`ActorLoopEnds`]. Every server entry point calls this, so the
/// channel topology is defined in exactly one place.
pub(crate) fn build_actor_channels(engine: &Engine) -> (EngineHandle, ActorLoopEnds) {
    let (req_tx, req_rx) = mpsc::channel::<EngineRequest>(REQ_CHANNEL_CAPACITY);
    // Status uses THREE channels driven from one place (the StatusEmitter):
    //  - `status_tx` (broadcast) delivers every status LIVE, so a transient
    //    pending flash ("Pulling…", "Launching…") is never coalesced away.
    //  - `status_clear_tx` (broadcast) delivers each key that was cleared so
    //    clients can dismiss the matching toast without waiting for a replacement.
    //    `None` = the anonymous slot; `Some(key)` = a named keyed op.
    //  - `status_snapshot_tx` (watch) always holds ALL OPEN statuses so a client
    //    connecting mid-status reads the full set once on connect (see
    //    `status_snapshot`), rather than waiting blank for the next update.
    let (status_tx, _status_rx) = broadcast::channel::<WireStatus>(256);
    let (status_clear_tx, _status_clear_rx) = broadcast::channel::<Option<String>>(256);
    let (status_snapshot_tx, status_snapshot_rx) = watch::channel::<Vec<KeyedWireStatus>>(vec![]);
    // Config-reload notifier: the loop fires `()` on each successful reload and the
    // web layer's forwarder turns it into a `config.changed` event. A small buffer
    // is plenty: reloads are rare and the forwarder drains promptly.
    let (config_reload_tx, _config_reload_rx) = broadcast::channel::<()>(8);
    // Spine-change notifier: the loop fingerprints the spine each tick and fires a
    // `SpineChange` per changed side; the web forwarder turns it into a coarse
    // `projects.changed` / `sessions.changed` event. A small buffer is plenty: the
    // forwarder drains promptly and a `Lagged` recovery just re-emits both coarse
    // signals (idempotent refetches).
    let (spine_change_tx, _spine_change_rx) = broadcast::channel::<SpineChange>(64);
    // Workspace-document publication: the loop replaces this value each time it
    // rebuilds the cached serialization, and every `/ws/events` connection
    // subscribed to a coarse topic is handed the new document. `None` is the
    // pre-first-build value; the loop replaces it before it serves anything.
    let (workspace_tx, workspace_rx) = watch::channel::<Option<Arc<WorkspaceDoc>>>(None);
    let shutdown_flag = Arc::new(AtomicBool::new(false));
    // How many `/ws/events` connections are up. Built here for the same reason as
    // `pty_input_owners`: the loop starts before the router exists, so both sides
    // have to be handed the same Arc. It is what tells a status raised while a
    // browser was watching from one raised into an empty room.
    let events_watchers = Arc::new(AtomicUsize::new(0));
    // The input-ownership registry is built alongside the channels because it,
    // too, is a bridge between the loop and the web layer: the PTY socket
    // handlers write claims into it and the loop's spine check reads them back
    // out to publish the owner per agent tab.
    let pty_input_owners = Arc::new(PtySizeOwners::default());
    // Driving or watching is read from this serve's ownership record.
    engine.attachments.use_owners(Arc::clone(&pty_input_owners));
    // Built here for the same reason as `pty_input_owners`: the loop starts
    // before the router exists, so both sides have to be handed the same Arc.
    let live_limits = Arc::new(LiveServerLimits::default());
    live_limits.set_presence_grace_seconds(engine.config.server.presence_grace_seconds);
    // The password and the rest of `[server.auth]` hold from the first request,
    // before any router seeds the other limits.
    live_limits.auth().store(
        &engine.config.server.auth,
        engine.config.source_text.as_str(),
    );
    // Filled by the serve path once its loop exists, which is after the actor is
    // already running on `dux server`. A `OnceLock` rather than a constructor
    // argument for exactly that reason; empty means nothing is serving, which is
    // what a reload on a TUI-only run sees.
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

/// Spawn the four global background workers on `engine`. Both `App::run` (the
/// TUI) and every server entry point spawn these, and the in-process flip hands
/// the SAME engine, with these workers already running, to the other surface,
/// which calls this again. The spawn helpers are individually idempotent for
/// the long-lived pollers (see `dux_core::engine`), so a redundant call here is
/// safe: it will not start a second poller.
pub(crate) fn spawn_global_workers(engine: &mut Engine) {
    engine.spawn_changed_files_poller();
    engine.spawn_branch_sync_worker();
    engine.spawn_project_branch_status_checks();
    engine.spawn_gh_status_check();
}

/// How long to wait for an agent provider to come up before failing a subscribe,
/// and the threshold after which a stale `Busy` entry is upgraded to `Warning`.
/// Shared with the TUI via `dux_core::statusline::BUSY_TIMEOUT`.
const LAUNCH_TIMEOUT: Duration = dux_core::statusline::BUSY_TIMEOUT;

/// A subscribe that is waiting for its provider to be launched/resumed. The reply
/// is held until `engine.providers` contains the session (success) or the
/// deadline passes (timeout).
struct PendingSubscribe {
    /// The TAB whose provider this subscribe is waiting on, never a session id:
    /// a subscribe to an extra tab parks its own tab id here, and both the
    /// `providers` probe and the `AgentLaunch` guard below are tab-keyed.
    tab_id: TabId,
    reply: Option<oneshot::Sender<Result<PtySubscription, String>>>,
    deadline: Instant,
}

/// Why a project setting a browser asked for was not wholly saved, in the
/// sentence the browser shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectSaveFailure {
    /// Nothing changed: the change was refused before it reached the worker,
    /// or the session database could not be written.
    NotSaved(String),
    /// The session database holds the change and memory follows it, but
    /// `config.toml` could not be updated, so the change can revert the next
    /// time dux starts. Half done, and the browser says so until dismissed.
    HalfSaved(String),
    /// The engine stopped answering after the request was sent (its thread
    /// went, or it dropped the reply), so the change may already be on the
    /// worker: nobody can say whether it was saved.
    NoAnswer,
}

/// A project setting saved on the project-persistence worker, whose route waits
/// for the worker's completion, matched by the id the dispatch handed out. The
/// reply is held until that completion is drained and `config.toml` mirrors it,
/// as [`PendingSubscribe`] holds a subscribe until its launch reports back. No
/// deadline of its own: the worker always reports back, a panic and a thread
/// that never started included, and a change a config reload holds back is
/// saved, and reported, when the reload lands.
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
        Action::UpdateEnv { project_name, .. } => Some(("environment", project_name)),
        Action::Add { .. } | Action::Remove { .. } | Action::Delete { .. } => None,
    }
}

/// The caller-facing end of the engine actor: every route reaches the `!Send`
/// engine through this cheap, cloneable handle, by request over a channel or
/// through the registries it shares by handle.
#[derive(Clone)]
pub struct EngineHandle {
    req_tx: mpsc::Sender<EngineRequest>,
    /// This dux's instance id, read from its database when the handle is made
    /// (see [`dux_core::storage::SessionStore::instance_id`]). `None` when it
    /// could not be read, which clients take as unknown. A consistency check
    /// only: public and repeatable, so it never feeds an auth, trust,
    /// ownership or ban decision.
    instance_id: Option<Arc<str>>,
    /// The engine's operation registry, shared by handle: a client polls a
    /// record by id here, off the engine thread, while the engine and the
    /// status emitter finish it.
    operations: dux_core::operations::Operations,
    /// The engine's attachment registry, shared by handle: the terminal
    /// sockets attach and detach here off the engine thread, and the engine
    /// reserves against it before every change that would end a terminal.
    attachments: dux_core::attachments::Attachments,
    /// The engine's per-worktree registry of operations in flight, shared by
    /// handle: the editor, upload and git routes run off the engine thread and
    /// still register the worktree they write into, so a removal waits for
    /// them and refuses them once it has begun.
    worktree_ops: dux_core::worktree_ops::WorktreeOps,
    status_tx: broadcast::Sender<WireStatus>,
    status_clear_tx: broadcast::Sender<Option<String>>,
    status_snapshot_rx: watch::Receiver<Vec<KeyedWireStatus>>,
    /// How many `/ws/events` connections are up. The events socket bumps it
    /// beside its connection-registry insert and drops it in the same guard that
    /// deregisters, so the count and the registry cannot come apart. The status
    /// emitter reads it to decide whether a bad final was raised into an empty
    /// room and should wait for the next page to open.
    events_watchers: Arc<AtomicUsize>,
    /// Notifies on each successful config reload (see [`ActorLoopEnds`]). The web
    /// layer subscribes via [`EngineHandle::subscribe_config_reloads`] and re-emits
    /// a `config.changed` event so clients refetch `/api/v1/bootstrap`.
    config_reload_tx: broadcast::Sender<()>,
    /// Notifies on each projects/sessions spine change (see [`ActorLoopEnds`]). The
    /// web layer subscribes via [`EngineHandle::subscribe_spine_changes`] and
    /// re-emits a coarse `projects.changed` / `sessions.changed` event. A client
    /// that reads the pushed document ignores it; an older one refetches
    /// `/api/v1/workspace` on it.
    spine_change_tx: broadcast::Sender<SpineChange>,
    /// The receiving end of the workspace-document publication (see
    /// [`ActorLoopEnds::workspace_tx`]). Held here for the whole life of the
    /// handle, mirroring `status_snapshot_rx`: a `watch` channel with no live
    /// receiver would make every publish a no-op, and connections come and go.
    workspace_rx: watch::Receiver<Option<Arc<WorkspaceDoc>>>,
    /// Tripped when the server is tearing down (`ReturnToTui`, `QuitProcess`, or a
    /// `Shutdown` request). PTY forwarders poll it so their blocking
    /// `recv_timeout` loop exits promptly even when the engine, and therefore
    /// the std-mpsc `Sender` in the `PtyClient` reader thread, stays alive
    /// across the flip. Without this, a forwarder parked on a never-disconnecting
    /// channel would wedge the tokio blocking pool and hang the runtime teardown.
    shutdown_flag: Arc<AtomicBool>,
    /// Shared clone of the engine's `has_active_processes` flag, so the
    /// changed-files poller can read whether any agent PTY is live with a local
    /// atomic load (deciding its 2s-vs-10s cadence) instead of an actor
    /// round-trip. The engine writes it; the handle only reads it.
    has_active_processes: Arc<AtomicBool>,
    /// The per-PTY input-ownership registry, shared three ways: the per-PTY
    /// socket handlers write claims/releases into it (via
    /// [`crate::server::AppState`], which clones this Arc out of the handle),
    /// the file-drop route reads its courtesy check from it, and the engine
    /// actor loop overlays it onto the spine so ownership is published to every
    /// client. Built here (in [`build_actor_channels`]) because the loop starts
    /// before the router exists, so the router cannot be the one to create it.
    pty_input_owners: Arc<PtySizeOwners>,
    /// The `[server]` limits a reload can move on a bound listener, shared with
    /// the router the same way and for the same reason as `pty_input_owners`.
    live_limits: Arc<LiveServerLimits>,
    /// Where this engine's config and session database live, for the auth
    /// layer's own writes (a password, a ban, the warning's dismissal) and its
    /// stored sessions.
    paths: Arc<dux_core::config::DuxPaths>,
    /// Which surface's start checks this engine's reload refuses a file by:
    /// `dux server`'s, or the terminal UI's for the flip and the background
    /// server, which run on the terminal UI's engine.
    reload_surface: dux_core::config::Surface,
    /// The web layer's address admission for this engine's whole life, so
    /// every serve over it shares bans held in memory, failure counts and
    /// waits (decided, after review: they belong to the dux process, not to
    /// one serve).
    admission: Arc<crate::auth::admission::Admission>,
    /// The same slot as [`ActorLoopEnds::tailscale_mode_control`], so the serve
    /// path can hand the actor its live Tailscale-mode handle after the actor is
    /// already running (which it always is on `dux server`).
    tailscale_mode_control: Arc<std::sync::OnceLock<crate::serve_legs::TailscaleModeControl>>,
    /// Test-only tally of the worktrees [`Self::refresh_changed_files`] was asked
    /// to recompute, newest last. That call is fire-and-forget into the actor
    /// channel, so a route test has no other way to prove the request was made,
    /// and "asked the engine to refresh" is exactly half of what a refresh-now
    /// route must get right.
    #[cfg(test)]
    refresh_requests: Arc<std::sync::Mutex<Vec<String>>>,
}

// Axum state must be `Send + Sync`; prove the handle satisfies that here so a future
// regression (e.g. swapping a channel type) fails at compile time, not at the axum
// router boundary.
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
    /// Hand the actor this serve's live Tailscale-mode handle. Called once per
    /// serve, before the first reload can happen; a second call is ignored.
    pub(crate) fn set_tailscale_mode_control(
        &self,
        control: crate::serve_legs::TailscaleModeControl,
    ) {
        let _ = self.tailscale_mode_control.set(control);
    }

    /// The teardown flag PTY forwarders poll. Cloned into each forwarder so a
    /// blocking `recv_timeout` loop can break within one timeout window once the
    /// server starts winding down, even though the underlying `PtyClient`'s
    /// `Sender` outlives the flip (`ReturnToTui` keeps PTYs alive). The same flag
    /// is held loop-side ([`ActorLoopEnds`]) and by `serve_with_engine`, which
    /// trips it the instant the engine loop returns.
    pub(crate) fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shutdown_flag)
    }

    /// Subscribe to every status the engine broadcasts to browsers, from now on.
    pub fn subscribe_status(&self) -> broadcast::Receiver<WireStatus> {
        self.status_tx.subscribe()
    }

    /// Subscribe to the clear broadcast. Each item is the key that was removed:
    /// `None` = the anonymous slot cleared, `Some(key)` = a named keyed op. The
    /// `/ws/events` socket converts each into a `status_cleared` event.
    pub fn subscribe_status_clears(&self) -> broadcast::Receiver<Option<String>> {
        self.status_clear_tx.subscribe()
    }

    /// All currently open statuses (anonymous + keyed), from the snapshot watch.
    /// A client connecting mid-operation reads this once and sends each entry as
    /// a `Status` frame so it sees all active toasts immediately (e.g. a
    /// "Launching agent…" Busy that hasn't resolved yet) instead of a blank
    /// line until the next live update. An empty `Vec` means nothing is showing.
    pub fn status_snapshot(&self) -> Vec<KeyedWireStatus> {
        self.status_snapshot_rx.borrow().clone()
    }

    /// A receiver for the pushed workspace document. Each `/ws/events`
    /// connection clones one and forwards every new document to the client that
    /// asked for the coarse topics, which is what keeps N clients from each
    /// pulling the same document on every coarse ping. The current
    /// value doubles as the replay a newly-subscribed connection is handed.
    pub(crate) fn workspace_docs(&self) -> watch::Receiver<Option<Arc<WorkspaceDoc>>> {
        self.workspace_rx.clone()
    }

    /// Publish a status from a non-engine producer (the changed-files
    /// `ChangesService`) THROUGH the shared status controller, not directly onto
    /// the broadcast, so it auto-clears on the same tone-aware policy as every
    /// other status and can never linger. The engine loop drains this and emits it
    /// via its `StatusEmitter`. A no-op if the engine loop has already exited.
    pub fn emit_status(&self, status: WireStatus) {
        // `try_send` (not `send().await`): this is sync fire-and-forget, called
        // from non-engine producers (the changed-files `ChangesService`). On a
        // full channel the status is dropped, only under extreme overload, but a
        // dropped status is worth a breadcrumb, so log the Full case with the
        // status's tone/key so the operator can tell WHICH producer's update went
        // missing. A Closed channel means the engine is already gone (normal
        // shutdown), so it stays silent.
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

    /// Publish a status a non-engine producer owes to BOTH surfaces, by putting
    /// it on the engine's own worker lane rather than on the web's broadcast.
    ///
    /// [`Self::emit_status`] is web-only by construction: what it sends reaches
    /// browsers and nothing else. A fact about the process, such as a background
    /// worker that fell over and was restarted, is owed to whoever is looking,
    /// so it goes down this road instead and is drained once by whichever
    /// surface is draining. Same fire-and-forget semantics as `emit_status`.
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

    /// Dismiss a keyed status without replacing it. The valid FINAL for an
    /// operation whose success is already visible on screen (see
    /// [`EngineRequest::ClearStatus`]); error paths must still post a real
    /// final. Same fire-and-forget semantics as [`Self::emit_status`].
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

    /// The warning and the error raised while no browser was connected, taken
    /// out of the controller in the same call. Asked once per joining
    /// `/ws/events` connection; see [`EngineRequest::TakeLateStatusFinals`].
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
    ) -> Result<WireCommandOutcome, String> {
        self.apply_wire_scoped(command, StatusScope::All).await
    }

    /// Reload `config.toml` after dux wrote it itself, without announcing it.
    pub(crate) async fn reload_after_own_config_write(&self) -> Result<WireCommandOutcome, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ReloadAfterOwnConfigWrite(tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await
            .map_err(|_| "engine reply dropped".to_string())?
            .map_err(|e| e.message)
    }

    /// Save one project setting and answer once it is written: the session
    /// database by the project-persistence worker, then memory and
    /// `config.toml` on the engine thread. See
    /// [`EngineRequest::SaveProjectSetting`].
    pub(crate) async fn save_project_setting(
        &self,
        command: WireCommand,
        origin: StatusScope,
    ) -> Result<(), ProjectSaveFailure> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::SaveProjectSetting(command, origin, tx))
            .await
            .map_err(|_| ProjectSaveFailure::NoAnswer)?;
        rx.await.map_err(|_| ProjectSaveFailure::NoAnswer)?
    }

    /// Like [`apply_wire_scoped`](Self::apply_wire_scoped), followed as an
    /// operation of `kind`: answers the outcome and the id of the record a
    /// client polls with [`Self::operations`].
    pub(crate) async fn apply_wire_operation(
        &self,
        command: WireCommand,
        origin: StatusScope,
        kind: OperationKind,
    ) -> Result<(WireCommandOutcome, OperationView), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ApplyWire(
                command,
                tx,
                origin,
                Some(Followed {
                    kind: Some(kind),
                    answered: true,
                    force_connected: false,
                    accepted_connected: None,
                    requester: None,
                }),
                RowAsker::current(),
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        let outcome = rx
            .await
            .map_err(|_| "engine reply dropped".to_string())?
            .map_err(|e| e.message)?;
        let record = outcome
            .operation
            .clone()
            .map(|record| *record)
            .ok_or_else(|| MISSING_OPERATION_RECORD.to_string())?;
        Ok((outcome, record))
    }

    /// Like [`apply_wire_scoped`](Self::apply_wire_scoped), with the same answer,
    /// for a change a route records as an operation the client did not follow.
    pub(crate) async fn apply_wire_recorded(
        &self,
        command: WireCommand,
        origin: StatusScope,
        kind: OperationKind,
    ) -> Result<WireCommandOutcome, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ApplyWire(
                command,
                tx,
                origin,
                Some(Followed {
                    kind: Some(kind),
                    answered: false,
                    force_connected: false,
                    accepted_connected: None,
                    requester: None,
                }),
                RowAsker::current(),
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await
            .map_err(|_| "engine reply dropped".to_string())?
            .map_err(|e| e.message)
    }

    /// A change that would end terminals somebody may be attached to, recorded
    /// as an operation of `kind` (followed when `answered`). Refused with who is
    /// attached unless `force_connected`; the record's view rides `outcome.operation`.
    pub(crate) async fn apply_wire_guarded(
        &self,
        command: WireCommand,
        origin: StatusScope,
        followed: Followed,
    ) -> Result<WireCommandOutcome, WireError> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ApplyWire(
                command,
                tx,
                origin,
                Some(followed),
                RowAsker::current(),
            ))
            .await
            .map_err(|_| WireError::from("engine thread gone".to_string()))?;
        rx.await
            .map_err(|_| WireError::from("engine reply dropped".to_string()))?
    }

    /// Whether this request's asker may make `change`, for a change the web
    /// layer carries out by itself that writes nothing to the disk.
    ///
    /// # Errors
    ///
    /// `423` with the engine's sentence while another device drives the row,
    /// `503` when the engine is gone.
    pub(crate) async fn admit_row_change(
        &self,
        change: RowChange,
    ) -> Result<(), crate::rest_common::RouteRejection> {
        self.admit_write(change).await.map(|_| ())
    }

    /// Whether this request's asker may write to the disk through `through`,
    /// answering the folders no destination of the write may be inside
    /// ([`dux_core::engine::Engine::admit_write`]). The caller checks its
    /// destinations against them off the async runtime
    /// ([`crate::git_routes::refuse_landing`]).
    ///
    /// # Errors
    ///
    /// `423` with the engine's sentence while another device drives the row,
    /// `503` when the engine is gone.
    pub(crate) async fn admit_write(
        &self,
        through: RowChange,
    ) -> Result<dux_core::engine::DrivenFolders, crate::rest_common::RouteRejection> {
        use axum::response::IntoResponse;
        let unavailable = || {
            crate::rest_common::RouteRejection::from(
                (
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    "the engine is unavailable; retry shortly",
                )
                    .into_response(),
            )
        };
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::AdmitRowChange(
                through,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| unavailable())?;
        rx.await
            .map_err(|_| unavailable())?
            .map_err(|sentence| crate::row_asker::driven_refusal(&sentence))
    }

    /// Who is attached to which agent tab and terminal.
    pub fn attachments(&self) -> &dux_core::attachments::Attachments {
        &self.attachments
    }

    /// The engine's operation registry.
    pub fn operations(&self) -> &dux_core::operations::Operations {
        &self.operations
    }

    /// Like [`apply_wire`](Self::apply_wire) but tags the command with the
    /// originating connection's [`StatusScope`], so every status it mints (the
    /// synchronous outcome, deferred busies and finals, worker busies) reaches
    /// only that connection.
    pub(crate) async fn apply_wire_scoped(
        &self,
        command: WireCommand,
        origin: StatusScope,
    ) -> Result<WireCommandOutcome, String> {
        self.apply_wire_scoped_err(command, origin)
            .await
            .map_err(|e| e.message)
    }

    pub(crate) async fn apply_wire_scoped_err(
        &self,
        command: WireCommand,
        origin: StatusScope,
    ) -> Result<WireCommandOutcome, WireError> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::ApplyWire(
                command,
                tx,
                origin,
                None,
                RowAsker::current(),
            ))
            .await
            .map_err(|_| WireError::from("engine thread gone".to_string()))?;
        rx.await
            .map_err(|_| WireError::from("engine reply dropped".to_string()))?
    }

    /// Bump and return the next monotonic changed-files revision for `session_id`
    /// (one actor round-trip). The counter is persisted in SQLite, so it never
    /// resets across restarts. Returns `0` only if the engine thread is gone.
    pub async fn next_changes_rev(&self, session_id: String) -> u64 {
        let (tx, rx) = oneshot::channel();
        let sid = session_id.clone();
        if self
            .req_tx
            .send(EngineRequest::NextChangesRev(session_id, tx))
            .await
            .is_err()
        {
            // The engine thread is gone (shutdown). Returning the 0 fallback is
            // safe (the client's `rev >=` apply guard treats it as redundant), but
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

    /// Whether any agent PTY is currently live, read as a local atomic load (no
    /// actor round-trip). The changed-files poller uses this to pick its cadence
    /// (2s when an agent is active, else 10s).
    pub fn has_active_processes(&self) -> bool {
        self.has_active_processes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Subscribe to a tab's PTY for a terminal socket of `page`, starting the
    /// tab when it is not running.
    ///
    /// # Errors
    ///
    /// The sentence to log when there is nothing to attach to: the tab could
    /// not be started, or starting it would change a row another device drives.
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
        // `try_send`: keystrokes are fire-and-forget from a sync caller. A full
        // channel means the producer is flooding far past the engine's drain
        // rate; shedding the write then is the intended overload behaviour (the
        // bounded channel + WS frame-size limit together cap memory).
        let _ = self
            .req_tx
            .try_send(EngineRequest::WritePty(session_id, bytes));
    }

    /// Enqueue a resize the owners lock has already stamped with `seq`, which
    /// travels along so the apply site can drop it if a later claim's geometry
    /// beat it to the child.
    pub fn resize_pty(&self, session_id: String, rows: u16, cols: u16, seq: u64) {
        // `try_send`: a resize dropped under overload is self-correcting (the next
        // resize re-establishes the size); no need to backpressure a sync caller.
        let _ = self
            .req_tx
            .try_send(EngineRequest::ResizePty(session_id, rows, cols, seq));
    }

    /// The PTY's current grid as `(rows, cols)`, or `None` when the id names no
    /// running PTY (or the engine is gone). Asked once per PTY-socket attach so
    /// the `connected` handshake can carry the geometry the child is drawing for.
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
        // `try_send`: a viewed ping is a periodic best-effort hint. Dropping one
        // under overload is harmless: the next ping (every ~2s while the tab is
        // foregrounded) re-stamps the engagement window.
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
    ) -> Result<(String, String), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::CreateTerminal(
                session_id,
                ticket,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// Create a project terminal (a plain shell at the project's repo root with
    /// no agent attached), replying `(terminal_id, label)`. Mirrors
    /// `create_terminal`.
    pub(crate) async fn create_project_terminal(
        &self,
        project_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::CreateProjectTerminal(project_id, ticket, tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// Create a standalone terminal (a plain shell in the user's home directory
    /// owned by nothing), replying `(terminal_id, label)`. Takes no owner id,
    /// which is the whole point of the kind.
    pub(crate) async fn create_standalone_terminal(
        &self,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::CreateStandaloneTerminal(ticket, tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// Add a terminal as the last tab of terminal row `row_id`, replying
    /// `(terminal_id, label)`. Mirrors `create_terminal`, judged for the row's
    /// driver as an agent's terminal is judged for the agent's.
    pub(crate) async fn create_terminal_row_tab(
        &self,
        row_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::CreateTerminalRowTab(
                row_id,
                ticket,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// The id of the row project or standalone terminal `terminal_id` is a tab
    /// of, `None` for an agent's terminal, an unknown id, or an engine thread
    /// that is gone.
    pub async fn terminal_row_of(&self, terminal_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TerminalRowOf(terminal_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Whether terminal row `row_id` is open; `false` too for an engine thread
    /// that is gone.
    pub(crate) async fn terminal_row_open(&self, row_id: String) -> bool {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TerminalRowOpen(row_id, tx))
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// Create an extra tab for `session_id` (provider `None` → project default),
    /// replying `(tab_id, provider)`. Direct-return, mirroring `create_terminal`.
    pub(crate) async fn create_agent_tab(
        &self,
        session_id: String,
        provider: Option<String>,
        ticket: Option<OperationTicket>,
    ) -> Result<(String, String), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::CreateAgentTab(
                session_id,
                provider,
                ticket,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// Start dormant tab `tab_id` explicitly (the "Start session" press). See
    /// [`EngineRequest::StartAgentTab`] for why this exists alongside the
    /// subscribe-launch path.
    pub(crate) async fn start_agent_tab(
        &self,
        tab_id: String,
        ticket: Option<OperationTicket>,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::StartAgentTab(
                tab_id,
                ticket,
                RowAsker::current(),
                tx,
            ))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// The session id that owns EXTRA tab `tab_id`, or `None` when the tab is
    /// unknown or is a session-slot tab. Used by the tab PTY socket and the tab REST routes
    /// to enforce that the tab belongs to the path's session before acting.
    pub async fn tab_session(&self, tab_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TabSession(tab_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The id of `session_id`'s session-slot tab (its first tab), or `None` when
    /// the session is unknown. The routing key for that tab's PTY, and the one
    /// way the HTTP and socket layers learn it.
    pub async fn slot_tab_id(&self, session_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SlotTabId(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Whether `tab_id` names `session_id`'s session-slot tab. An unknown session
    /// answers `false`: it has no slot tab to name.
    pub async fn is_slot_tab(&self, session_id: String, tab_id: &str) -> bool {
        self.slot_tab_id(session_id).await.as_deref() == Some(tab_id)
    }

    /// The create-agent branch preflight for `(project_id, name)`: whether a new
    /// agent of that name would start fresh or attach to an existing branch.
    /// `None` when the project is unknown or the engine thread is gone. The create
    /// route uses this to refuse an unconfirmed existing-branch attach with a
    /// confirmable 409 (an existing branch is never attached silently).
    pub async fn create_agent_branch_plan(
        &self,
        project_id: String,
        name: String,
    ) -> Option<dux_core::git::CreateAgentBranchPlan> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::CreateAgentBranchPlan(project_id, name, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The owner (session or project) of companion terminal `terminal_id`, or
    /// `None` when the terminal is unknown or the engine thread is gone. The
    /// nested terminal PTY sockets and the `DELETE .../terminals/:tid` routes use
    /// this to enforce that the terminal belongs to the path's owner before
    /// acting on it.
    pub async fn terminal_owner_of(&self, terminal_id: String) -> Option<TerminalOwner> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TerminalOwnerOf(terminal_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// A terminal's owner and the absolute directory it was spawned in: the root
    /// a terminal-rooted editor serves from. `None` when the terminal is unknown
    /// or the engine thread is gone. The owner rides along so the caller can put
    /// the terminal's real owner and the address it was asked at through
    /// `TerminalOwner::is_at_route` before serving anything.
    pub async fn terminal_root(
        &self,
        terminal_id: String,
    ) -> Option<(TerminalOwner, std::path::PathBuf)> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::TerminalRoot(terminal_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Gracefully wind down the engine: SIGTERM the agent/terminal children so
    /// CLIs can save state for a later resume, then stop the engine thread.
    /// Errors are ignored: if the thread is already gone, shutdown has already
    /// happened.
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.req_tx.send(EngineRequest::Shutdown(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// The runtime PTY key a pane's addressed `pane_id` names: a terminal id or
    /// a tab id, with the bare per-agent spelling of a slot tab resolved to that
    /// tab. `None` when the id names nothing or the engine thread is gone.
    ///
    /// A route holding a pane id resolves it HERE, once, before asking anything
    /// else about it, so a lookup against a runtime map keyed by the real pty
    /// (input ownership, say) and a lookup that resolves the id itself cannot
    /// answer about two different things.
    pub async fn pty_key_for_pane_id(&self, pane_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::PtyKeyForPaneId(pane_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Resolve `pty_id` to a file-drop destination. `None` when the pty id is
    /// unknown or the engine thread is gone.
    pub async fn file_drop_destination(
        &self,
        pty_id: String,
    ) -> Option<dux_core::file_drop::FileDropDestination> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::FileDropDestination(pty_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Resolve `pty_id` plus a root-relative directory to an editor file-tree
    /// drop destination: an agent's worktree, or a terminal's pinned spawn
    /// directory. `None` when the pty id is unknown or the engine thread is
    /// gone.
    pub async fn file_drop_tree_destination(
        &self,
        pty_id: String,
        dir: String,
    ) -> Option<dux_core::file_drop::FileDropDestination> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::FileDropTreeDestination(pty_id, dir, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The agent pane whose changed files a drop on `pty_id` could affect, as
    /// `(session id, worktree)`. `None` when no agent is behind the pane or the
    /// engine thread is gone.
    pub async fn file_drop_refresh_target(
        &self,
        pty_id: String,
    ) -> Option<(String, std::path::PathBuf)> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::FileDropRefreshTarget(pty_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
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
    ) -> Option<dux_core::engine::SessionGitAccess> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SessionGitAccess(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    pub(crate) async fn managed_working_copies(
        &self,
        session_ids: Vec<String>,
    ) -> Vec<(String, std::path::PathBuf, dux_core::git::FolderRepoStatus)> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ManagedWorkingCopies(session_ids, tx))
            .await
            .is_err()
        {
            return Vec::new();
        }
        rx.await.unwrap_or_default()
    }

    pub(crate) async fn record_managed_worktree_status(
        &self,
        session_id: String,
        status: dux_core::git::FolderRepoStatus,
    ) -> bool {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::RecordManagedWorktreeStatus(
                session_id, status, tx,
            ))
            .await
            .is_err()
        {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// See [`EngineRequest::SessionMissingDirectoryReason`].
    pub async fn session_missing_directory_reason(&self, session_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SessionMissingDirectoryReason(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// See [`EngineRequest::StandaloneFolder`].
    pub async fn standalone_folder(&self, session_id: String) -> StandaloneFolderAnswer {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::StandaloneFolder(session_id, tx))
            .await
            .is_err()
        {
            return StandaloneFolderAnswer::UnknownSession;
        }
        rx.await.unwrap_or(StandaloneFolderAnswer::UnknownSession)
    }

    /// See [`EngineRequest::NewFolderLookup`]. `None` when the engine is
    /// gone.
    pub async fn new_folder_lookup(
        &self,
        name: String,
    ) -> Option<dux_core::agent_job::NewFolderLookup> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::NewFolderLookup(name, tx))
            .await
            .ok()?;
        rx.await.ok()
    }

    /// See [`EngineRequest::RenamePushedProbe`].
    pub async fn rename_pushed_probe(&self, session_id: String) -> Option<(String, String)> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::RenamePushedProbe(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// See [`EngineRequest::SessionBranchDeleteInputs`].
    pub async fn session_branch_delete_inputs(
        &self,
        session_id: String,
    ) -> Option<dux_core::engine::BranchDeleteInputs> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SessionBranchDeleteInputs(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    pub(crate) async fn session_worktree(&self, session_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SessionWorktree(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The repo-root path of project `project_id`, or `None` when the project is
    /// unknown or the engine thread is gone.
    pub async fn project_path(&self, project_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ProjectPath(project_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Snapshot the process trees the resource monitor should sample. `None` if
    /// the engine is gone (the handler then returns 503), distinguishing a dead
    /// engine from a real "nothing is running" empty list.
    pub async fn resource_targets(&self) -> Option<Vec<dux_core::worker::ResourceTarget>> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ResourceTargets(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Snapshot the build-/config-static bootstrap projection for
    /// `GET /api/v1/bootstrap`. `None` if the engine is gone (the handler then
    /// returns 503), distinguishing a dead engine from a real empty payload.
    pub async fn bootstrap(&self) -> Option<dux_core::viewmodel::BootstrapView> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::Bootstrap(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Snapshot the running providers list, shipped defaults, usage, and save
    /// version for `GET /api/v1/providers`. `None` when the engine is gone.
    pub async fn providers(&self) -> Option<dux_core::viewmodel::ProvidersView> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::Providers(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Snapshot the projects/sessions/sidebar spine for the thin per-resource
    /// reads (`/api/v1/projects`, `/api/v1/sessions`). `None` if the engine is gone (the handler then
    /// returns 503), distinguishing a dead engine from a real empty payload.
    pub async fn spine(&self) -> Option<dux_core::viewmodel::SpineView> {
        let (tx, rx) = oneshot::channel();
        if self.req_tx.send(EngineRequest::Spine(tx)).await.is_err() {
            return None;
        }
        rx.await.ok()
    }

    /// The pre-serialized workspace document for `GET /api/v1/workspace`, served
    /// from the loop's cache with its `rev` already inside it. The same bytes the
    /// push frame carries. `None` if the engine is gone (the handler then returns
    /// 503), distinguishing a dead engine from a real payload.
    pub async fn spine_json(&self) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SpineJson(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Project ONLY the session with `id` for `GET /api/v1/sessions/:id`, with the
    /// terminals that session owns. The outer `Option` is `None` if the engine is
    /// gone (503); the inner `None` means the session id is unknown (404).
    pub async fn session(
        &self,
        id: String,
    ) -> Option<
        Option<(
            dux_core::viewmodel::SessionView,
            Vec<dux_core::viewmodel::TerminalView>,
        )>,
    > {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::Session(id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Attach a pull request to a session from the raw typed reference.
    /// Returns the operation record the attach is followed by, its id being
    /// the keyed status op id; the outcome rides the status toast stream and
    /// finishes the record. A synchronous refusal (gh unavailable, empty
    /// reference, unknown session) is `Err` with the engine's message.
    pub(crate) async fn attach_pull_request(
        &self,
        session_id: String,
        raw: String,
        scope: StatusScope,
    ) -> Result<OperationView, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::AttachPullRequest(session_id, raw, scope, tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// See [`EngineRequest::PullRequestBranches`].
    pub(crate) async fn pull_request_branches(
        &self,
        session_id: String,
    ) -> Result<dux_core::viewmodel::PrBranchesView, String> {
        let (tx, rx) = oneshot::channel();
        self.req_tx
            .send(EngineRequest::PullRequestBranches(session_id, tx))
            .await
            .map_err(|_| "engine thread gone".to_string())?;
        rx.await.map_err(|_| "engine reply dropped".to_string())?
    }

    /// Resolve the session id produced by create op `op_id` (returned in
    /// `WireCommandOutcome.created_op_id`). `None` while the create is still in
    /// flight, the entry has expired, or the engine thread is gone.
    pub async fn created_session_for_op(&self, op_id: String) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::CreatedSessionForOp(op_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok().flatten()
    }

    /// Subscribe to config-reload notifications. The web layer forwards each into a
    /// `config.changed` event on its event bus so subscribed clients refetch
    /// `/api/v1/bootstrap`.
    pub fn subscribe_config_reloads(&self) -> broadcast::Receiver<()> {
        self.config_reload_tx.subscribe()
    }

    /// Subscribe to projects/sessions spine-change notifications. The web layer
    /// forwards each into a coarse `projects.changed` / `sessions.changed` event
    /// on its event bus. The document those events describe is pushed separately
    /// (see [`EngineHandle::workspace_docs`]); a client that cannot read the push
    /// refetches `/api/v1/workspace` on the event instead.
    pub(crate) fn subscribe_spine_changes(&self) -> broadcast::Receiver<SpineChange> {
        self.spine_change_tx.subscribe()
    }

    /// The shared per-PTY input-ownership registry (see the field doc). The
    /// router clones this into `AppState` so the PTY socket handlers, the
    /// file-drop courtesy check, and the loop's spine overlay all operate on
    /// the one map.
    pub(crate) fn pty_input_owners(&self) -> Arc<PtySizeOwners> {
        Arc::clone(&self.pty_input_owners)
    }

    /// The `[server]` limits a config reload can move without a restart. The
    /// router clones this into `AppState`; the actor stores each reload into it.
    /// See the `worktree_ops` field.
    pub fn worktree_ops(&self) -> &dux_core::worktree_ops::WorktreeOps {
        &self.worktree_ops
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

    /// The configured preferred editor name for the "open in editor" action
    /// (`config.editor.default`). Empty if the engine is gone, in which case the handler
    /// falls back to the first detected editor.
    pub async fn editor_default(&self) -> String {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::EditorDefault(tx))
            .await
            .is_err()
        {
            return String::new();
        }
        rx.await.unwrap_or_default()
    }

    /// The directory the add-project picker should open at, resolved from the
    /// live config. `None` if the engine is gone, in which case the browse handler falls
    /// back to `$HOME` on its own.
    pub async fn browse_start_dir(&self) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::BrowseStartDir(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// The snapshot the standalone picker's project shortcuts are built from.
    /// `None` if the engine is gone.
    pub async fn standalone_shortcut_inputs(
        &self,
    ) -> Option<dux_core::standalone_shortcuts::ShortcutInputs> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::StandaloneShortcutInputs(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Fire-and-forget: ask the engine to recompute changed-files for `worktree`
    /// (after an HTTP git mutation). The refreshed lists are served by the REST
    /// changed-files read; nothing to await here.
    pub fn refresh_changed_files(&self, worktree: String) {
        #[cfg(test)]
        self.refresh_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(worktree.clone());
        // `try_send`: a dropped refresh under overload self-heals, because the periodic
        // changed-files poller recomputes the lists on its next pass regardless.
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
    pub async fn admit_manager_removal(
        &self,
        project_id: String,
        path: std::path::PathBuf,
        branch: dux_core::worktree_manager::BranchRemoval,
    ) -> Option<dux_core::worktree_manager::RemovalAdmission> {
        let (reply, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::AdmitManagerRemoval {
                project_id,
                path,
                branch,
                reply,
            })
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// See [`EngineRequest::AdmitLeftoverRemoval`].
    pub async fn admit_leftover_removal(
        &self,
        project_id: String,
        path: std::path::PathBuf,
        delete_branches: Vec<String>,
    ) -> Option<dux_core::leftover_folders::LeftoverAdmission> {
        let (reply, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::AdmitLeftoverRemoval {
                project_id,
                path,
                delete_branches,
                reply,
            })
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// See [`EngineRequest::DestructiveCheck`]. `None` when the engine is gone.
    pub async fn destructive_check(
        &self,
        path: std::path::PathBuf,
    ) -> Option<dux_core::engine::DestructiveCheck> {
        let (reply, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::DestructiveCheck(path, reply))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Snapshot the inputs to classify a project's managed worktrees (project,
    /// paths, sessions). Instant: the git classification runs off-thread in the
    /// caller. `None` when the project id is unknown.
    pub(crate) async fn project_worktree_inputs(
        &self,
        project_id: String,
    ) -> Option<ProjectWorktreeInputs> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ProjectWorktreeInputs(project_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The refusal `command` would meet at admission now (see
    /// [`EngineRequest::WireAdmissionRefusal`]); `None` when it would be
    /// admitted or the engine thread is gone.
    pub(crate) async fn wire_admission_refusal(&self, command: WireCommand) -> Option<String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::WireAdmissionRefusal(Box::new(command), tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// The project list, host policy, per-host git protocols, the program the
    /// pull request lookup runs and the gh-availability flag the pull-request
    /// reference resolver needs. See
    /// [`EngineRequest::PullRequestResolutionInputs`].
    pub(crate) async fn pull_request_resolution_inputs(
        &self,
    ) -> Option<PullRequestResolutionInputs> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::PullRequestResolutionInputs(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Resolve a session's startup-command-log context: the dux paths and the
    /// session's owning project id. Instant lookup: the log directory listing /
    /// file read runs off-thread in the caller (the `project_worktree_inputs`
    /// precedent). `None` when the session id is unknown.
    pub async fn session_startup_log_context(
        &self,
        session_id: String,
    ) -> Option<(dux_core::config::DuxPaths, String)> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::SessionStartupLogContext(session_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Resolve a project's startup-command-log context: the dux paths, present
    /// only when the project id is known. Instant lookup, mirroring
    /// [`EngineHandle::session_startup_log_context`]; the directory listing / file
    /// read runs off-thread in the caller. `None` when the project id is unknown.
    pub async fn project_startup_log_context(
        &self,
        project_id: String,
    ) -> Option<dux_core::config::DuxPaths> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ProjectStartupLogContext(project_id, tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.unwrap_or(None)
    }

    /// Read the raw `config.toml` text for the Monaco config editor (or the plain
    /// render of the running config if the file is missing). `Err` on a read
    /// failure or a dead engine thread, so the editor never opens on blank
    /// content the user could save over their real config.
    pub(crate) async fn read_raw_config(&self) -> Result<RawConfig, String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::ReadRawConfig(tx))
            .await
            .is_err()
        {
            return Err("the engine is not available".to_string());
        }
        rx.await
            .unwrap_or_else(|_| Err("the engine did not reply".to_string()))
    }

    /// Validate and write raw `config.toml` text from the Monaco editor, over
    /// the file the editor read: `token` is the one [`Self::read_raw_config`]
    /// handed out. [`RawWriteError::Changed`] when the file moved since that
    /// read; [`RawWriteError::Refused`] for no token, invalid TOML, a refused
    /// change, an IO failure, or a dead engine thread.
    pub(crate) async fn write_raw_config(
        &self,
        content: String,
        token: Option<String>,
    ) -> Result<(), RawWriteError> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::WriteRawConfig(content, token, tx))
            .await
            .is_err()
        {
            return Err(RawWriteError::Refused(
                "the engine is not available".to_string(),
            ));
        }
        rx.await.unwrap_or_else(|_| {
            Err(RawWriteError::Refused(
                "the engine did not reply".to_string(),
            ))
        })
    }

    /// Read the inputs `dux_core::first_load::plan` needs. `None` when the engine
    /// thread is gone, in which case the caller shows no screen at all rather
    /// than guessing (and, critically, stamps nothing).
    pub(crate) async fn first_load_inputs(&self) -> Option<FirstLoadInputs> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::FirstLoadInputs(tx))
            .await
            .is_err()
        {
            return None;
        }
        rx.await.ok()
    }

    /// Record `version` as seen. This is the write that makes a dismissal shared
    /// between the web UI and the TUI: one SQLite row, read by both.
    pub(crate) async fn mark_version_seen(&self, version: String) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        if self
            .req_tx
            .send(EngineRequest::MarkVersionSeen(version, tx))
            .await
            .is_err()
        {
            return Err("the engine is not available".to_string());
        }
        rx.await
            .unwrap_or_else(|_| Err("the engine did not reply".to_string()))
    }
}

/// Everything the first-load gate needs, read off the engine thread in one
/// round-trip. See [`EngineRequest::FirstLoadInputs`].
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

/// Relaunch agents with auto-reopen intent, once, at server startup. The
/// headless counterpart of the TUI's `auto_reopen_eligible_sessions`: the
/// ELIGIBILITY rule is core-owned (`Engine::auto_reopen_candidates`, the same
/// matrix the TUI applies), and every candidate launches through the shared
/// chokepoint (`build_agent_launch_request` with
/// `AgentLaunchKind::StartupAutoReopen`, dispatched via
/// `Command::DispatchAgentLaunch`), never a hand-rolled spawn. The wire drain
/// already understands the kind: success is silent (mirroring the TUI) and a
/// failure surfaces through the shared launch-failed path.
///
/// Runs only on the fresh-server path (`spawn_engine_thread`, i.e. `dux
/// serve`): the TUI-flip path hands over a LIVE engine whose agents are
/// already in their intended state, so re-running the pass there would be
/// wrong. Must run AFTER `bootstrap_engine`, whose
/// `normalize_restored_sessions` settles restored statuses first, mirroring
/// the TUI's restore-then-reopen ordering. No client is connected this early,
/// so the user-facing signal is a log line rather than a keyed status; the
/// per-launch statuses ride the normal worker-event drain once the loop runs.
/// Returns the number of launches actually dispatched.
pub(crate) fn auto_reopen_agents_on_startup(engine: &mut Engine) -> usize {
    let candidates = engine.auto_reopen_candidates();
    if candidates.is_empty() {
        return 0;
    }
    dux_core::logger::info(&auto_reopen_log_line(candidates.len()));
    let mut launched = 0;
    for session in candidates {
        let id = session.id.clone();
        let request = engine.build_agent_launch_request(
            session,
            dux_core::model::ConversationStart::Resume,
            (24, 80),
            AgentLaunchKind::StartupAutoReopen,
        );
        match engine.apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        }) {
            // The chokepoint refuses (closing session, in-flight collision) by
            // returning `launched: false`, not an `Err`; log it like the
            // subscribe path does rather than counting it as a launch.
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

/// Spawn the engine thread. Returns a handle and the thread's join handle.
///
/// This is the dedicated-thread server path (`dux server`): the engine lives on
/// its own std thread for its whole life. The channel setup, worker spawns, and
/// loop body are shared with the in-process flip ([`crate::serve_with_engine`])
/// via [`build_actor_channels`], [`spawn_global_workers`], and
/// [`run_engine_loop`]. This path simply runs the loop on a spawned thread and
/// drops the returned engine. The control closure always returns `Continue`, so
/// the loop's only exit is the inline `Shutdown` request, exactly as before.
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
        // The dedicated thread never asks the loop to exit; the loop stops only
        // on the `Shutdown` request handled inline. The returned engine is
        // dropped here (thread end).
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

/// Whether handling `req` can change the projected spine (the projects /
/// sessions / sidebar snapshot that [`fingerprint_halves`] serializes), and so
/// must bump `mutation_version` to open the change-gated spine check.
///
/// EXHAUSTIVE ON PURPOSE, with no wildcard arm. A wildcard arm would compile no
/// matter what is added to [`EngineRequest`] and silently answer "changed
/// nothing" for everything new, so a new kind's change would reach the browser
/// only when the ~2s self-healing backstop noticed. With no wildcard, a new
/// variant does not build until somebody says which answer it deserves.
///
/// The two errors are not symmetric, so lean one way. Answering `false` for a
/// real mutator is the BUG this shape exists to prevent (the browser is told
/// late, or the fingerprint compare never runs at all in that window).
/// Answering `true` for something that turns out to be a read costs one extra
/// fingerprint serialize per ~250ms interval and nothing else. Where the answer
/// is not obvious from the handler, answer `true` and say so on the arm.
fn request_mutates_spine(req: &EngineRequest) -> bool {
    match req {
        // Writers. `ApplyWire` is the named loop chokepoint (every wire command
        // the web can issue). The three terminal creates and the tab create each
        // add a row the sidebar renders. `SubscribePty` is a writer too, and was
        // the omission that proved the point: opening an agent's socket launches
        // the provider when it is not already up (`handle_subscribe` ->
        // `launch_agent`), which flips the session live, and it also spawns a PR
        // check and stamps the viewed/attention state.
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

        // The attach dispatch itself only mints a pending status op and spawns
        // the lookup worker, but the worker's result lands as an engine event
        // that pins the PR onto the session view (`SessionView.pr`), so lean
        // `true` per the asymmetry note above.
        | EngineRequest::AttachPullRequest(..)

        // Writers of the per-tab activity/attention state that the spine
        // projects. `WritePty` calls `note_pty_input`, which is what lights the
        // `typing` flag on `SessionView` / `TerminalView` / the tab views;
        // `NoteViewed` calls `note_agent_viewed_if_known`, which clears
        // `needs_attention`. Both are also observed by the per-tick
        // `poll_attention_transitions` / streaming polls, so answering `true`
        // here mostly makes the same-tick case prompt rather than next-tick.
        | EngineRequest::WritePty(..)
        | EngineRequest::NoteViewed(..)
        | EngineRequest::RecordManagedWorktreeStatus(..)

        // Tears down every PTY and marks the agent sessions Detached, so it is a
        // mutator by any reading. Handled inline in the loop, which then breaks
        // out, so this answer is never actually consulted; it is stated
        // truthfully rather than left as a convenient `false`.
        | EngineRequest::Shutdown(..) => true,

        // Pure projections and instant clones off engine state: `Spine`,
        // `Session`, `Bootstrap`, `ResourceTargets` and `CreatedSessionForOp`
        // all call `&self` methods on `Engine`; `SpineJson` serves the loop's
        // cached string. Nothing here can write.
        EngineRequest::Spine(..)
        | EngineRequest::SpineJson(..)
        | EngineRequest::Session(..)
        | EngineRequest::Bootstrap(..)
        | EngineRequest::Providers(..)
        | EngineRequest::ResourceTargets(..)
        | EngineRequest::CreatedSessionForOp(..)

        // Lookups: each arm is an `iter().find()` or a `HashMap::get` followed by
        // a clone of what it found (worktree path, repo root, terminal owner, tab
        // owner, project/session log context, worktree inputs). Read-only by
        // construction.
        | EngineRequest::TerminalOwnerOf(..)
        | EngineRequest::TerminalRoot(..)
        | EngineRequest::TerminalRowOf(..)
        | EngineRequest::TerminalRowOpen(..)
        | EngineRequest::TabSession(..)
        | EngineRequest::SlotTabId(..)
        | EngineRequest::SessionWorktree(..)
        | EngineRequest::SessionBranchDeleteInputs(..)
        | EngineRequest::PullRequestBranches(..)
        | EngineRequest::RenamePushedProbe(..)
        | EngineRequest::StandaloneFolder(..)
        | EngineRequest::NewFolderLookup(..)
        | EngineRequest::SessionGitAccess(..)
        | EngineRequest::ManagedWorkingCopies(..)
        | EngineRequest::SessionMissingDirectoryReason(..)
        | EngineRequest::PtyKeyForPaneId(..)
        | EngineRequest::FileDropDestination(..)
        | EngineRequest::FileDropTreeDestination(..)
        | EngineRequest::FileDropRefreshTarget(..)
        | EngineRequest::ProjectPath(..)
        | EngineRequest::ProjectWorktreeInputs(..)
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
        | EngineRequest::StandaloneShortcutInputs(..)

        // Attach to an ALREADY-RUNNING PTY, or push bytes at one. Deliberately
        // distinct from `SubscribePty`: `SubscribeTerminal` never launches
        // anything (an unknown terminal id is an error, not a spawn), and
        // `ResizePty` resolves the client through `pty_for`, which borrows the
        // engine immutably. Neither adds, removes, or restates a spine row.
        | EngineRequest::SubscribeTerminal(..) | EngineRequest::ResizePty(..)

        // A read of a live PTY's grid through the same immutable `pty_for`
        // borrow `ResizePty` uses. It clones two integers out from under the
        // terminal lock and writes nothing anywhere.
        | EngineRequest::PtyGridSize(..)

        // Read-only git. `create_agent_branch_preflight` is a `branch_exists`
        // probe answering "fresh or existing branch?"; it writes nothing.
        | EngineRequest::CreateAgentBranchPlan(..)

        // A pure read of what the caller needs to resolve a typed pull request
        // reference: the project list, the GitHub host policy, and whether the
        // from-PR command is available. It clones all three and sends them back.
        // The per-project git calls happen on the CALLER's worker, not here.
        | EngineRequest::PullRequestResolutionInputs(..)

        // Writes that land somewhere the spine does not project. The changed-files
        // revision counter and the last-seen version are SQLite rows that no
        // `SpineView` field reads; the raw config save is persist-only by design
        // (`write_raw_config_on_engine` writes the file and leaves `engine.config`
        // untouched until an explicit reload). `RefreshChangedFiles` only spawns a
        // worker (`&self`), and the refreshed lists arrive through the worker-event
        // drain, which bumps the version itself.
        | EngineRequest::NextChangesRev(..)
        | EngineRequest::MarkVersionSeen(..)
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

/// The browser-facing notice for one reaped PTY, or `None` where the reaping is
/// its own announcement.
///
/// Shared by the web layer's own maintenance sweep and by
/// [`EngineService::note_drained_maintenance`], which stands in for it when the
/// terminal UI is the surface that swept. One builder so the two paths cannot
/// drift into telling a browser different things about the same exit.
///
/// `None` is the answer whenever the row itself LEAVES the screen in the same
/// sweep AND the surface it left is still there to have shown it going: the
/// sidebar is always there, and the tab strip is there from two tabs up. What
/// survives is the case where nothing else says why: a dormant tab whose row is
/// still sitting there, the workspace-level warning that the whole agent
/// detached, and a closed tab whose strip left with it, where the pane silently
/// changes provider and no pill is on screen to have been seen leaving.
fn prune_wire_status(pruned: &dux_core::engine::PrunedPty) -> Option<WireStatus> {
    match pruned.kind {
        // A last-tab exit detaches the whole agent, which is a workspace-level
        // event worth a warning. A tab exit that leaves siblings running is
        // routine and scoped: never the loud "Agent exited" warning (which would
        // falsely imply the agent died).
        // A resume the provider REFUSED is the one exit whose reason is already
        // on screen and about to be thrown away with the pane: the CLI said why
        // it would not continue and what to do instead, so the warning quotes it
        // rather than making the user open the agent to find out.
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
        // The tab stays, dormant. Nothing else on screen distinguishes a pill
        // whose process just ended from one that was never launched, so this
        // sentence is the only word the user gets.
        PrunedPtyKind::Agent => Some(WireStatus::new(
            "info",
            dux_core::status_text!["Tab (", n(pruned.label), ") exited."],
        )),
        // The terminal's row is gone from the sidebar in the same breath.
        PrunedPtyKind::Terminal => None,
    }
}

/// How a drained reaction's web-side follow-ups are routed.
///
/// The follow-up BODIES are identical either way; this only decides which of
/// them are allowed to run. It exists because a process can now have two
/// surfaces reading one worker-event stream, and roughly four reactions carry a
/// follow-up that DOES something rather than merely reporting something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FollowupRouting {
    /// Run every follow-up that matches the reaction. What a process with one
    /// surface wants: `dux server` and the flip are the only drainer, so every
    /// reaction they see is theirs and there is nobody else to defer to.
    RunEverything,
    /// Run only the follow-ups [`Engine::followup_owner`] assigns to the web.
    /// The terminal UI is the drainer in this mode and holds the other half of
    /// those reactions, so an unrouted follow-up would run on both surfaces.
    ///
    /// Measured, so the difference is not mysterious: the two modes diverge only
    /// for a routed reaction whose op id is absent from the web pending-op maps,
    /// and every web dispatch site forwards a real op id into its worker, so
    /// `dux server` and the flip cannot tell the two apart. `RunEverything` is
    /// nonetheless what they pass, because their equivalence is a property of
    /// today's call sites rather than of this function.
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

/// Where the request drain prints shutdown progress, if anywhere.
///
/// `dux server` owns its terminal and an operator running it in the foreground
/// should see the agents winding down, so it hands its console over. The flip
/// prints the same lines through its own console from its own teardown, and the
/// background server shares the terminal with the TUI; both pass `Silent` here
/// and rely on `dux.log`.
///
/// This flag is about PRINTING, not about the `Shutdown` request itself, which
/// SIGTERMs every agent wherever it arrives. Only `EngineHandle::shutdown` sends
/// one and only `run_plain_http` calls it, so the flip and the background server
/// cannot receive one today. Worth knowing if that ever changes: on the
/// background-server path a `Shutdown` would wind down the agents of a terminal
/// UI that never asked, so a new sender needs a reason and a gate.
#[derive(Clone)]
pub(crate) enum ShutdownEcho {
    /// `dux server`: the progress prints on its console, and a second stop
    /// signal forces the quit through the shared state.
    Console(crate::console::Console, Arc<crate::QuitForce>),
    Silent,
}

/// Everything the engine loop keeps between iterations, so one iteration's worth
/// of web-side work can also be driven from the terminal UI's own run loop.
///
/// The split follows one rule: the shared maintenance sweeps have exactly ONE
/// runner per process, and that runner is whoever drains `worker_rx`. In
/// `dux server` and the flip that is [`run_engine_loop`], which therefore calls
/// [`Self::run_maintenance`]. While the background server runs behind a live TUI,
/// the TUI drains and sweeps, and the only thing left for the web layer is
/// [`Self::service_engine_once`]: resolve pending subscribes, check the spine,
/// drain requests, retire timed-out statuses.
pub(crate) struct EngineService {
    req_rx: mpsc::Receiver<EngineRequest>,
    /// Route every status through the shared `KeyedStatusController` so the web
    /// gets the SAME auto-clear + pending→final behaviour as the TUI from one
    /// place. The emitter upserts by key, broadcasts each status LIVE, and keeps
    /// the Vec snapshot watch in sync so connecting clients see all open toasts
    /// at once. [`Self::tick_statuses`] upgrades a stale Busy→Warning and drops
    /// finals that have aged past `FINAL_REPLAY_WINDOW`. It takes no
    /// `status_clear_seconds`: under `StatusRetention::Emit` how long a toast
    /// stays on SCREEN belongs to the browser, and the only server-side lifetime
    /// left is the fixed replay window.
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
    /// Workspace-global (single-tenant server), last-subscribe-wins across
    /// browser clients, deliberately NOT the engine's `watched_session_id` (that
    /// is the TUI's changed-files watch). Gates the tight foreground PR check so a
    /// socket reconnect for an already-focused agent doesn't re-fire it (only a
    /// real focus change does).
    last_pr_foregrounded: Option<String>,
    /// Change-gated spine check (fingerprints, cached `/spine` JSON, backstop
    /// accumulator). Seeded from the current state so the first tick does not emit
    /// a spurious change for an unchanged spine and a `/spine` read before the
    /// first change still serves a valid body.
    spine_check: SpineCheck,
    /// In-memory spine mutation version: bumped after each spine mutator (a wire
    /// apply or a `CreateTerminal` request, a worker-event drain, a changed
    /// terminal-foreground refresh, a non-empty PTY prune, and, while the
    /// background server runs, anything the terminal UI applied). The spine check
    /// runs the serialize only when this (or `streaming_version`) moved since its
    /// last pass, so idle ticks cost nothing.
    mutation_version: u64,
    /// In-memory streaming-transition version: bumped whenever any agent's
    /// time-derived `is_agent_streaming()` flag flips (see
    /// `poll_streaming_transitions`), which a mutation counter cannot observe.
    streaming_version: u64,
    /// Per-agent last-seen streaming flag, carried across ticks so transitions can
    /// be detected O(1) without re-deriving history each tick.
    prev_streaming: std::collections::HashMap<String, bool>,
    /// Per-tick snapshot of the engine's needs-attention set, carried across ticks
    /// so a set/clear can bump the spine-change gate promptly instead of waiting
    /// for the ~2s backstop (see `poll_attention_transitions`).
    prev_attention: std::collections::HashSet<TabId>,
    /// Tick counter for throttling the spine fingerprint/cache check (see
    /// `SPINE_CHECK_TICK_INTERVAL`) so it is evaluated ~every 250ms rather than
    /// every tick.
    tick_count: u64,
    /// True between a raw `config.toml` "Save" (disk written, not yet adopted) and
    /// the next reconcile (an explicit reload, or the reconcile a config-static
    /// mutation performs). Drives the clobber-safe reconcile in `handle_request`.
    config_disk_ahead: bool,
    shutdown_echo: ShutdownEcho,
    /// Which way of serving this loop runs for, for the reload's restart warning.
    surface: ServeSurface,
    /// The serve's live Tailscale-mode handle, empty only when nothing is
    /// serving. Every serve fills it, background mode included; background mode
    /// simply does not run this loop, so its reload is the terminal UI's.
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
            .ending_reservations_of(engine.attachments.clone()),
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
            shutdown_echo,
            surface: ServeSurface::DuxServer,
        };
        // Raised before this server existed, so no browser of it was told: it
        // waits for the first one, as one raised with nobody connected does.
        if let Some(warning) = engine.standing_missing_provider_warning() {
            let _ = service.status.send(WireStatus::from_update(&warning));
        }
        service
    }

    /// Open the spine-change gate for this iteration. The fingerprint compare in
    /// [`SpineCheck::maybe_check`] stays the precise emit gate, so an over-broad
    /// bump only costs a serialize.
    pub(crate) fn note_mutation(&mut self) {
        self.mutation_version = self.mutation_version.wrapping_add(1);
    }

    /// The web-side follow-ups for ONE drained reaction, in the order the actor
    /// loop has always run them.
    ///
    /// Deliberately takes the reaction by reference and does NOT consume it: the
    /// terminal UI applies the same reaction by value straight afterwards, so the
    /// seam has to be pre-consume. The one follow-up that genuinely needs
    /// ownership (adopting a reloaded config) is therefore not here; see
    /// [`Self::announce_config_reload`] for the half the web needs.
    pub(crate) fn fanout_reaction(
        &mut self,
        engine: &mut Engine,
        reaction: &EventReaction,
        routing: FollowupRouting,
    ) {
        for status in dux_core::wire::wire_statuses_from_reaction(reaction) {
            let _ = self.status.send(status);
        }
        // `gh_available` rides the bootstrap document, which a browser fetches
        // at connect and then only on `config.changed`, so a flip in whether
        // GitHub features work has to ride that same signal: without it a
        // browser keeps hiding (or offering) the pull-request entries, and a
        // momentary rate limit stands until the page is reloaded.
        // The integration switch, the hosts the clone dialog's folder
        // suggestion reads and the settings ride the same document, so a
        // change to only those nudges the same way.
        if peek_gh_availability_changed(reaction).is_some() || peeks_bootstrap_moved(reaction) {
            let _ = self.config_reload_tx.send(());
        }
        // NOT origin-routed, deliberately, and for the same reason as the launch
        // follow-up further down: it looks its own session up in a web pending map
        // first and does nothing when the delete was not web-started. It starts no
        // work either way, it only resolves a keyed op the web itself opened,
        // which is what makes self-guarding enough here where it is not enough for
        // the routed arms below.
        for status in engine.drive_delete_followup(reaction) {
            let _ = self.status.send(status);
        }
        // The checkout-default-branch inspection (worker 1) just produced a
        // Known-default reaction: spawn the switch (worker 2). Its completion
        // posts NonDefaultBranchCheckoutCompleted, whose status flows through
        // the wire_statuses_from_reaction drain above on the next iteration.
        if Self::web_owns(engine, reaction, routing) {
            for status in engine.drive_checkout_followup(reaction) {
                let _ = self.status.send(status);
            }
            // The add-project "Check Out & Add" switch (worker 2) just succeeded:
            // AddProjectAfterBranchCheckout drives the actual project add here
            // (the TUI does this in workers.rs). A switch FAILURE instead produced
            // an error Status, already surfaced by the wire_statuses drain above.
            for status in engine.drive_add_project_followup(reaction) {
                let _ = self.status.send(status);
            }
            // A new-agent-from-PR lookup (gh pr view) just resolved: the TUI would
            // open a name prompt here, but the web already sent the name, so
            // OpenNewAgentPromptForPr drives the actual CreateAgentRequest::PullRequest
            // dispatch. A lookup FAILURE instead produced a keyed error Status
            // (resolving the PR-lookup op), already surfaced by the wire_statuses
            // drain above. On SUCCESS the followup hands off to the create busy and
            // returns the PR-lookup op's clear key so its spinner is dismissed.
            let pr_followup = engine.drive_pr_lookup_followup(reaction);
            for status in pr_followup.statuses {
                let _ = self.status.send(status);
            }
            for key in pr_followup.clear_keys {
                self.status.clear(key);
            }
            // A clone is ready: add the project and dispatch its agent, whose
            // busy takes over from the clone's, which is dismissed.
            let clone_followup = engine.drive_clone_followup(reaction);
            for status in clone_followup.statuses {
                let _ = self.status.send(status);
            }
            for key in clone_followup.clear_keys {
                self.status.clear(key);
            }
        }

        // A reconnect / force-restart launch reported back: resolve the web
        // launch op (Engine::pending_web_launch_ops) so its "Launching…" /
        // "Starting fresh…" busy is replaced by the same-key final (or cleared
        // when the session vanished). Create-kind launch finals are resolved
        // engine-side and ride the wire_statuses drain above.
        //
        // Not origin-routed: it looks its own session up in a web pending map
        // first and does nothing when the launch was not web-started, which is
        // the same guard `followup_owner` would apply.
        let launch_followup = engine.drive_web_launch_followup(reaction);
        for status in launch_followup.statuses {
            let _ = self.status.send(status);
        }
        for key in launch_followup.clear_keys {
            self.status.clear(key);
        }
        // A StatusOp resolved to `Final::Clear`, or a warning withdrawn because
        // what it said is over: dismiss the keyed toast.
        if let dux_core::engine::EventReaction::ClearStatus(key) = reaction {
            self.status.withdraw(key.clone());
        }

        // Routed: while the terminal UI drains, a save it asked for is its own
        // to mirror into config.toml and report, and a browser's is this
        // layer's alone, so config.toml is written once either way.
        if let EventReaction::ProjectPersistenceOutcome(outcome) = reaction
            && Self::web_owns(engine, reaction, routing)
        {
            self.mirror_project_change(engine, outcome);
        }
    }

    /// A project change was saved to SQLite, or failed to be, and memory
    /// already follows a saved one: mirror it into the portable `config.toml`
    /// so a later TUI start doesn't clobber it, and answer the browser waiting
    /// on it, if one is. `Added` wrote config inline in command.rs, and a
    /// `PersistenceFailed` saved nothing, so neither writes here.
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
                        .send(Err(ProjectSaveFailure::NotSaved(
                            message.message().to_string(),
                        )))
                        .is_err()
                    {
                        let _ = self.status.send(WireStatus::new("error", message));
                    }
                }
                return;
            }
            ProjectPersistenceView::Added { .. } => Ok(()),
            _ => engine.persist_projects_to_config(),
        };
        let Err(e) = config_written else {
            if let Some(waiting) = waiting {
                let _ = waiting.reply.send(Ok(()));
            }
            return;
        };
        let message = match named {
            Some((setting, project_name)) => dux_core::status_text![
                "The ",
                setting,
                " for project ",
                q(project_name),
                " was saved to the database, but config.toml could not be updated, so it can \
                 revert the next time dux starts: ",
                format!("{e:#}"),
            ],
            None => StatusText::plain(format!(
                "Saved to the database, but config.toml could not be updated: {e:#}"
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
        // STICKY: SQLite and the portable config now disagree about
        // the same project. That is textbook half-done, and dux treats
        // config/DB divergence as a first-class hazard elsewhere (a
        // later TUI start reads the config, not the database, so the
        // change silently reverts). Fixing it means editing config.toml,
        // outside anything the toast can offer.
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

    /// Tell web clients that config-static state changed, WITHOUT adopting the
    /// config: the reloaded config is applied by whoever drains the event, and
    /// while the background server runs that is the terminal UI, whose own reload
    /// arm has never had a reason to fire this.
    ///
    /// Called BEFORE the drainer applies the config, because the seam is
    /// pre-consume, so nothing here may change what a route answers: the two
    /// live limits move in [`Self::note_config_applied`] instead. The cost,
    /// accepted and stated: if the drainer's apply then FAILS, a browser has been
    /// told to refetch a config that did not take. It refetches
    /// `/api/v1/bootstrap` and reads the config still in force, so the browser
    /// ends up correct either way; what it loses is the news that the reload
    /// failed, which the surface that failed it is the one showing.
    pub(crate) fn announce_config_reload(&mut self, engine: &Engine, reaction: &EventReaction) {
        // A config the engine adopted after its own apply failed is already
        // in force: browsers refetch it and hear what only a restart applies,
        // as for one that applied. Its outcome follows on the reload's key,
        // from the terminal UI's drain.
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
        // Says what has actually happened at this point, and no more. The
        // drainer has not adopted the config yet (the seam is pre-consume), so
        // "new settings are active" would be a claim about a step that has not
        // run and may still fail. What is true here is that the file was read and
        // that browsers are being told to refetch.
        //
        // KEYED on the reload's own key: the drainer posts the apply's answer on
        // that key through the worker lane, so a failed apply replaces this
        // sentence here instead of leaving "reloaded" standing in a browser.
        // A reload dux asked for after its own write is nobody's news, and the
        // drainer answers it with nothing that would replace this.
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

    /// The reload's follow-up for `dux server` and the flip, whose reload this loop owns; the
    /// reaction may arrive wrapped in a `Multi`. A config in force after a failed apply gets
    /// everything a successful reload owes, and a client following the reload learns how it ended.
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

    /// Take on the file a raw save left on disk ahead of memory, exactly as a
    /// reload does (decided, after review): judged by the serving surface's
    /// own start check, and once applied, put in force through
    /// [`Self::config_in_force`], so its `[server.auth]`, the pull-request
    /// sync and the restart warning follow it as they follow every reload.
    /// Kept ahead, with the reason, when the file cannot be taken on: applying
    /// the command would save a memory that never saw the disk edits.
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

    /// Everything a reload owes the running server once `engine.config` replaces `before`, the
    /// terminal UI's pull-request sync included. Answers the restart warning it raised, if any.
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
        self.live_limits
            .store_from(&engine.config.server, engine.config.source_text.as_str());
        // Signal the web layer that config-static state changed so it emits a
        // `config.changed` event and clients refetch `/api/v1/bootstrap`.
        // Fire-and-forget: an `Err` only means no forwarder is listening (e.g.
        // the TUI flip), which is fine.
        let _ = self.config_reload_tx.send(());
        // The `[server]` bind section only takes effect at startup; a reload
        // cannot rebind listeners. Warn so the user knows a restart is needed
        // for those specific changes to take effect.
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
        // `[server] tailscale` IS live, so a reload that changed it acts rather
        // than warning. This is the reload owner for `dux server` and for the
        // flip. Background mode fills the same slot but never runs this loop,
        // so its reload is the terminal UI's and there is no double apply. The
        // parsed MODE, never the raw string: the value is trimmed and
        // case-insensitive, so a user who retyped "Auto" must not have their
        // listener stopped and started for nothing.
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
                        .then(|| String::from(report.message.clone()));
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
        restart_warning.map(String::from)
    }

    /// Adopt the two live `[server]` limits from a config the drainer has already
    /// applied. The companion seam's post-apply half; see
    /// [`dux_core::background_serve::BackgroundServeCompanion::note_config_applied`].
    pub(crate) fn note_config_applied(&self, config: &dux_core::config::Config) {
        self.live_limits
            .store_from(&config.server, config.source_text.as_str());
    }

    /// The shared maintenance sweeps, run by whoever drains `worker_rx`.
    ///
    /// EXACTLY ONE runner per process. The terminal UI runs its own equivalents
    /// inside `drain_events`, so while the background server is on this function
    /// is not called at all: calling it there would reap PTYs twice, sweep the
    /// resume fallbacks twice, and dispatch a deferred worktree removal twice.
    pub(crate) fn run_maintenance(&mut self, engine: &mut Engine) {
        // Consume each provider's received-data flag once per tick and stamp
        // the engine's activity map, so bytes that arrived this tick count
        // toward the `working` projection in the spine read below. This is the
        // single poll site for the web surface (the TUI run loop is the single
        // poll site for the other surface).
        engine.poll_pty_activity();

        // Drain attention/progress signals right after activity so the progress
        // report and any output it also produced land in the same tick. Keeps the
        // "working" override truthful and maintains the per-tab attention flag.
        engine.poll_agent_signals();

        // Re-ask `gh` when the periodic re-check is due. The terminal UI runs
        // this from its own run loop, so while the background server is on this
        // sweep does not run at all and the probe is not doubled.
        engine.poll_gh_probe_schedule();

        // The two change-detection polls also run inside `check_spine`, which is
        // where they matter for a surface that does no sweeping. Keeping them here
        // as well preserves this loop's original ordering. Precisely: they are
        // pure compares against snapshots this struct carries, so calling them
        // twice costs nothing, and the FIRST of the two calls is the one that can
        // see a transition, which means a change is noticed one call earlier than
        // it would be otherwise. That is consequence-free, because the fingerprint
        // compare downstream is the emit gate and an early bump only buys it a
        // serialize it was going to do anyway.
        self.poll_change_signals(engine);

        // Refresh companion-terminal foreground commands so the spine's
        // `foreground_cmd` tracks what's running. The engine throttles this by
        // wall-clock (~2s), so calling it every tick is cheap.
        //
        // Bump #3: only when the refresh actually changed a `foreground_cmd` (a
        // throttled no-op or an unchanged probe returns false), so a quiet terminal
        // does not reopen the gate every interval.
        if engine.refresh_terminal_foregrounds() {
            self.note_mutation();
        }

        // Reap PTYs that an individual delete/close SIGTERMed and that have now
        // exited or passed their grace deadline (force-killed + dropped): the
        // non-blocking background half of graceful close. For a reaped agent whose
        // delete also removes its worktree, dispatch that removal now, only after
        // the agent's process is actually gone (the existing
        // `WorktreeRemoveCompleted` path then drives its status).
        let reaped = engine.reap_terminating_ptys();
        for removal in reaped.removals {
            let _busy = engine.dispatch_deferred_worktree_removal(removal);
        }
        // A detach request's spinner is retired by what actually happened to the
        // child, not by a timer: the reaper is the only place that knows whether
        // the agent went on its own or had to be forced.
        for outcome in reaped.detach_finals {
            self.note_mutation();
            for status in dux_core::wire::wire_statuses_from_reaction(&outcome.into_reaction()) {
                let _ = self.status.send(status);
            }
        }
        // Tabs a recreate stopped start again once the reaper above has seen
        // the last of them go: their launches take the same followup path the
        // resume-fallback relaunches below do, and the recreate's spinner is
        // answered by its final. Same fixed seed size as every web launch.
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

        // Resume-fallback sweep (both detection windows), BEFORE the exit prune:
        // a `--continue` that came up empty or a resume that hung past its
        // timeout is relaunched fresh here, so `dux serve` gets the same
        // continue-then-fresh behavior the TUI has instead of showing "Agent
        // exited" (the prune below would otherwise reap the exited resume
        // candidate and mark the agent Detached). Each retry's launch reaction
        // is surfaced through the same web launch-followup path the drained
        // reactions use, and a retry mutates the spine.
        // The web launches at a fixed (24, 80) seed size (the real size arrives
        // on the first client subscribe/resize), matching the other web launch
        // sites in this file.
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

        // Reap agent/terminal PTYs whose child process exited so they stop
        // lingering in `providers`/`companion_terminals` and disappear from the
        // spine, broadcasting a status for each so web clients learn.
        //
        // Bump #4: only when something was actually pruned (the returned Vec is
        // non-empty), since a prune that found nothing left the spine untouched.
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

    /// Emit what [`Self::run_maintenance`] would have emitted for sweeps ANOTHER
    /// surface ran, and open the change gate for them.
    ///
    /// The concurrent path's drainer is the terminal UI, so this function is the
    /// only way a browser hears about an agent that exited or a terminal that
    /// closed while the TUI is up. It runs the same status builder and the same
    /// two bump rules as the sweep it stands in for, and does no sweeping of its
    /// own: everything here has already happened.
    pub(crate) fn note_drained_maintenance(
        &mut self,
        maintenance: &dux_core::background_serve::DrainedMaintenance,
    ) {
        if maintenance.foregrounds_changed {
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

    /// One iteration of the web-only servicing: the whole of what the web layer
    /// needs when it is NOT the surface draining worker events.
    ///
    /// `dux server` and the flip compose the same pieces individually (with the
    /// has-active-processes sync in its original slot between the request drain
    /// and the status tick), so the two paths run identical code in an identical
    /// order.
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
                // The launch worker finished but no provider came up: it failed.
                // Fail fast with a clear message instead of waiting for the timeout;
                // the specific error was already broadcast on the status stream.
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

    /// The two change-detection polls that open the spine-change gate for state a
    /// mutation counter cannot see. Pure reads: they compare the engine against
    /// snapshots this struct carries and touch nothing else, which is why calling
    /// them twice in one iteration is free.
    fn poll_change_signals(&mut self, engine: &Engine) {
        // Push attention set/clear promptly: the `needs_attention` projection is
        // event-derived (a mutation counter can't see it flip), so this O(1)
        // compare bumps `mutation_version` on any change to open the fingerprint
        // gate. The fingerprint (which includes `needs_attention`) stays the
        // precise emit gate.
        poll_attention_transitions(engine, &mut self.prev_attention, &mut self.mutation_version);

        // Track per-agent streaming transitions. The `working` flag is time-derived
        // (it flips off once AGENT_STREAMING_WINDOW lapses), so a mutation counter
        // cannot see it; this O(1) poll bumps `streaming_version` on any flip so the
        // spine check opens on idle->working / working->idle.
        poll_streaming_transitions(
            engine,
            &mut self.prev_streaming,
            &mut self.streaming_version,
        );
    }

    /// The projects/sessions/sidebar spine is signaled via coarse events.
    /// Evaluated every Nth tick (see `SPINE_CHECK_TICK_INTERVAL`); the actual
    /// fingerprint serialize runs only when a change signal moved or the
    /// backstop fired (see `SpineCheck::maybe_check`), so idle ticks cost nothing.
    /// A failed send means no web forwarder is listening (e.g. the TUI flip),
    /// which is fine.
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
        let mut mutated = false;
        let mut stopped = false;
        loop {
            let admitted = self.req_rx.try_recv().map(|req| admit_request(engine, req));
            let req = match admitted {
                Ok(Some(req)) => req,
                Ok(None) => continue,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    stopped = true;
                    break;
                }
            };
            // Bump #1: every request that can move the spine, decided ONCE for
            // the whole drain by the exhaustive `request_mutates_spine` (which
            // covers the arms handled inline below as well as the ones
            // `handle_request` takes). Decided before `req` is moved; the
            // fingerprint compare downstream stays the precise emit gate, so an
            // over-broad `true` only costs a serialize.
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
                            let _ =
                                reply.send(Err(ProjectSaveFailure::NotSaved(error.to_string())));
                        }
                    }
                }
                EngineRequest::SpineJson(reply) => {
                    // Serve the loop-local cache (handled here, not in
                    // `handle_request`, which has no access to it).
                    let _ = reply.send(self.spine_check.doc.json.to_string());
                }
                EngineRequest::Shutdown(reply) => {
                    // Trip the teardown flag first so any PTY forwarders exit
                    // promptly (symmetry with the flip; harmless here since the
                    // engine drop will also disconnect their channels).
                    self.shutdown_flag
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    // SIGTERM children, wait up to the configured web grace for
                    // them to flush state, then mark agent sessions Detached.
                    // Handled here (not in `handle_request`) because it must stop
                    // the loop. `shutdown_ptys` logs the start/result to dux.log;
                    // on the `dux server` path it runs through the one
                    // wind-down the flip uses too, so the console prints the
                    // same timestamped lines and a second stop signal cuts the
                    // wait short the same way. The flip runs its own shutdown
                    // after its loop; the background server stays silent.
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
                // A config-changing command over a file a raw save left ahead
                // of memory takes the file on first, as a reload does, or is
                // refused saying why.
                EngineRequest::ApplyWire(cmd, reply, origin, operation, asker)
                    if cmd.mutates_config_static() && self.config_disk_ahead =>
                {
                    match self.adopt_disk_config(engine) {
                        Ok(()) => handle_request(
                            engine,
                            EngineRequest::ApplyWire(cmd, reply, origin, operation, asker),
                            &mut self.status,
                            &self.config_reload_tx,
                            &mut self.config_disk_ahead,
                            &self.pty_input_owners,
                        ),
                        Err(message) => {
                            dux_core::logger::warn(&format!("[server] {message}"));
                            let _ = reply.send(Err(message.into()));
                        }
                    }
                }
                other => {
                    handle_request(
                        engine,
                        other,
                        &mut self.status,
                        &self.config_reload_tx,
                        &mut self.config_disk_ahead,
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

/// The shared engine request/drain loop. Runs on the CALLER's thread (a spawned
/// std thread for `dux server`, the main thread for the in-process flip) and
/// owns `engine` for the loop's duration, returning it on exit so the flip can
/// resume the TUI around the same live engine (PTYs intact).
///
/// A thin composition of [`EngineService`]'s pieces, in the order this loop has
/// always run them. It is also the process's ONE worker-event drainer while it
/// runs, which is why it is the surface that calls
/// [`EngineService::run_maintenance`].
///
/// `control` is consulted once at the top of each outer iteration: `Exit` stops
/// the loop and returns the engine WITHOUT shutting down any PTYs (the flip's
/// `ReturnToTui` path relies on this). The inline `Shutdown` request still stops
/// the loop too, and it SIGTERMs the children (the CLI/quit teardown).
pub(crate) fn run_engine_loop(
    mut engine: Engine,
    ends: ActorLoopEnds,
    shutdown_echo: ShutdownEcho,
    surface: ServeSurface,
    mut control: impl FnMut() -> LoopControl,
) -> Engine {
    let tick = ends.tick;
    let mut svc = EngineService::new(&engine, ends, shutdown_echo);
    svc.surface = surface;
    loop {
        // Caller-driven exit (the flip's status screen asked to stop). Checked
        // before any work so an exit takes effect on the next tick. PTYs are
        // left untouched: teardown, if any, is the caller's responsibility.
        if matches!(control(), LoopControl::Exit) {
            break;
        }

        // Draining worker events may insert a launched provider (AgentLaunchReady)
        // into `engine.providers`, which resolves pending subscribes below.
        while let Ok(event) = engine.worker_rx.try_recv() {
            let reaction = engine.process_worker_event(event);
            // Bump #2: a worker event can insert/remove a provider, flip a session
            // status, or apply a project mutation, all of it spine state. Bump
            // unconditionally; the fingerprint compare stays the precise emit gate.
            svc.note_mutation();
            svc.fanout_reaction(&mut engine, &reaction, FollowupRouting::RunEverything);

            // A reload worker re-read config.toml; apply the new config to the
            // running engine. This consumes `reaction`, so it MUST be the last
            // use of it in the loop body (all `&reaction` borrows above end
            // first).
            svc.apply_reload_followup(&mut engine, reaction);
        }

        svc.run_maintenance(&mut engine);
        svc.resolve_pending_subscribes(&mut engine);
        svc.check_spine(&engine);
        let drained = svc.drain_requests(&mut engine);
        if drained.stopped {
            break;
        }
        // Keep the changed-files poller's cadence flag in step with the live PTY
        // count. Placed at the END of the iteration deliberately: both the halves
        // that move the count run above it, the exit prune that drops PTYs whose
        // child died and the request drain that launches new ones, so one call
        // here sees both directions. The TUI does the same thing once per tick
        // from its own run loop.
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

/// Borrow the reloaded `Config` out of a reload follow-up reaction WITHOUT
/// consuming it, the pre-consume twin of [`take_apply_reloaded_config`].
///
/// Needed because the background-server seam sees each reaction by reference,
/// before the terminal UI applies it: the web half of a reload (announcing
/// `config.changed`) has to read the incoming config to compare bind settings,
/// while the drainer keeps the value to adopt.
fn peek_apply_reloaded_config(reaction: &EventReaction) -> Option<&dux_core::config::Config> {
    match reaction {
        EventReaction::ApplyReloadedConfig(config) => Some(config),
        EventReaction::Multi(reactions) => reactions.iter().find_map(peek_apply_reloaded_config),
        _ => None,
    }
}

/// Wraps the WS status channels so every status flows through one shared
/// [`KeyedStatusController`]: [`send`](Self::send) upserts the status by key,
/// refreshes the Vec snapshot watch (all open statuses, for clients connecting
/// mid-operation), and broadcasts it LIVE so a transient pending flash is never
/// coalesced away; [`tick`](Self::tick), called once per loop iteration,
/// expires timed-out entries, pushes removed keys onto `clear_tx` (so the WS
/// forwarder sends `StatusCleared` frames), and upgrades stale Busy entries
/// to Warning (busy-timeout). The `send` method name and broadcast return type
/// let the loop's existing call sites stay unchanged.
struct StatusEmitter {
    tx: broadcast::Sender<WireStatus>,
    clear_tx: broadcast::Sender<Option<String>>,
    snapshot_tx: watch::Sender<Vec<KeyedWireStatus>>,
    /// How many `/ws/events` connections are up right now, so the emitter can
    /// tell a status raised while a browser was watching from one raised while
    /// none was. The controller cannot answer that; it knows about statuses, not
    /// sockets. Bumped by the events socket beside its registry insert, and by
    /// the guard that deregisters it, so the two cannot come apart.
    watchers: Arc<AtomicUsize>,
    controller: KeyedStatusController,
    /// A keyed final landing here finishes the operation records waiting on its key, since
    /// every final the web raises passes through this emitter (see [`dux_core::operations`]).
    operations: dux_core::operations::Operations,
    /// The engine's attachment registry: a final also ends the reservations
    /// waiting on its key (see [`dux_core::attachments::Life::Key`]).
    attachments: dux_core::attachments::Attachments,
    /// Statuses for the terminal UI's status line while one services this emitter (`None` for
    /// `dux server`): those raised for every surface by a client with no connection here.
    for_terminal: Option<Vec<WireStatus>>,
    /// Most recent generation for each keyed status so `clear` can guard
    /// against dismissing a newer status placed on the same key by a
    /// concurrent operation (e.g. a rapid retry during commit-msg generation).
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
            for_terminal: None,
            tx,
            clear_tx,
            snapshot_tx,
            watchers,
            // The web REPLAYS this snapshot to every `/ws/events` connection at
            // connect and again after a broadcast lag, so a retained final would
            // be re-raised as a fresh toast on every page load, every new tab and
            // every reconnect, forever. A `Busy` is live state a late joiner must
            // learn about; a final is an event it legitimately missed. See
            // [`dux_core::statusline::StatusRetention`].
            // Sharing the engine's live-key set is what tells a slow operation
            // from an abandoned one; without it a spinner is timed out on
            // twenty seconds of silence however long the work really takes.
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

    /// Upsert the status in the controller (keyed or anonymous), refresh the
    /// Vec snapshot, then broadcast it live. Returns how many receivers the
    /// broadcast reached (zero when nobody is subscribed), which every call site
    /// discards with `let _ =`. Not the broadcast's own `Result`: its error
    /// variant carries the whole status back, which is too large to return.
    fn send(&mut self, status: WireStatus) -> usize {
        let tone = StatusTone::from_wire(&status.tone);
        // Before the quiet gate below: a final withheld from the web is still
        // the outcome of the change a client is waiting on.
        if tone != StatusTone::Busy
            && let Some(key) = status.key.as_deref()
        {
            self.operations.finish_by_key(
                key,
                tone,
                &status.message,
                status.segments.as_deref(),
                Instant::now(),
            );
            self.attachments.finish_key(key);
        }
        // A status quiet on the web is the command's answer and not a
        // notification: it already rode back to its caller in the outcome, so it
        // must not enter the controller (which would replay it to every joining
        // tab) and must not be broadcast. This is the ONE gate, so a site
        // marking a status quiet cannot be undone by whichever path it happens
        // to travel.
        //
        // Only an INFO may be withheld. A warning, an error and a spinner all
        // report something the screen cannot be standing in for, whatever the
        // site asked for.
        if status.quiet_on.web && tone == StatusTone::Info {
            // A keyed final still has a spinner to take down: withholding the
            // sentence must not strand the busy it was the answer to. When the
            // busy refuses to go (a sticky one waits for the user), the sentence
            // is shown instead, because a spinner nothing retires is worse than
            // a toast nobody needed.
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
        // Nobody is connected, so this is being broadcast to an empty room and
        // replayed to nobody. Tell the controller, which holds a bad final in
        // that case for the first client to arrive. The ONE place the web emits,
        // so the flag and the entry cannot come apart.
        if self.watchers.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            self.controller.mark_unwatched(status.key.as_deref());
        }
        let _ = self.snapshot_tx.send(self.controller.snapshot());
        self.tx.send(status).unwrap_or(0)
    }

    /// Explicitly clear a keyed entry (remove from the controller, push the
    /// key onto `clear_tx` so the WS forwarder sends a `StatusCleared` frame,
    /// refresh the snapshot). Guards with the generation stored when the busy
    /// was emitted so a concurrent in-flight cannot be prematurely dismissed.
    /// Returns whether the entry actually went: the controller refuses to
    /// retire a sticky one, and a caller that was counting on this to take a
    /// spinner down has to know it did not.
    /// Hand over the held bad finals and forget them, refreshing the published
    /// snapshot so nothing downstream reads a controller state that has moved.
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

    fn drain_held_unwatched(&mut self) -> Vec<KeyedWireStatus> {
        self.controller.drain_held_unwatched()
    }

    fn restore_held_unwatched(&mut self, held: Vec<KeyedWireStatus>) {
        self.controller.restore_held_unwatched(Instant::now(), held);
    }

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

    /// [`Self::clear`] for a withdrawn warning, which may be withdrawn long
    /// after it left the replay snapshot: it is taken down on every page that
    /// still shows it and from what waits for the next page to connect.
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

    /// Expire timed-out entries: upgrade a stale Busy→Warning and drop finals
    /// that have aged past `FINAL_REPLAY_WINDOW`. Pushes cleared keys onto
    /// `clear_tx` (for the WS forwarder's `StatusCleared` frames) and broadcasts
    /// upgraded entries as live `WireStatus` updates. Short-circuits when
    /// nothing changed so idle ticks cost nothing.
    ///
    /// `changes.purged` MUST be part of that short-circuit test even though it
    /// produces no frame: it is the count of finals that left the replay
    /// snapshot, so skipping on it alone would leave `snapshot_tx` publishing
    /// entries the controller has already dropped, and the stale-replay bug
    /// would survive in the copy the sockets actually read.
    ///
    /// A busy whose operation the engine still holds is re-broadcast rather than
    /// upgraded to a false "timed out" (the controller answers that from the
    /// live-key set it shares with the engine), and that re-broadcast is also
    /// what re-arms the browser's own leak guard on the spinner.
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
            });
        }
    }
}

/// Fingerprint the two halves of the projected spine as `(projects, sessions)`
/// JSON strings, for the loop's coarse change detection.
///
/// The sidebar is deliberately EXCLUDED from both fingerprints: it is fully
/// DERIVED from projects + sessions, so every sidebar input change is already
/// captured by one of the two halves: a project name/`path_missing` change moves
/// the projects fingerprint, and a session `project_id`/order/orphan transition
/// moves the sessions fingerprint. Folding the sidebar (which embeds project
/// fields) into the sessions half instead made a PROJECT-only change spuriously
/// fire `sessions.changed`. Since either event means the whole document was
/// rebuilt and republished, the sidebar still reaches the client on whichever
/// side fired.
///
/// Terminals ARE included, folded into the half that matches their owner: left
/// out of both halves, a terminal's label, foreground command, working flag or
/// drag order could change WITHOUT any coarse event firing, and no client would
/// ever refetch. A session-owned terminal moves the sessions half, a project
/// terminal the projects half.
///
/// A STANDALONE terminal belongs to neither naturally, so one has to be
/// chosen. It moves the SESSIONS half, because that
/// is the event the flat sidebar list's churn already fires on and because
/// either event carries the whole document regardless. What matters
/// is that it fires on ONE of them: firing on neither is the silent-omission bug
/// this whole partition exists to prevent.
///
/// The check builds the spine through [`owned_spine`] (the engine projection
/// plus the web-layer input-owner overlay) and hands it here, so ownership
/// flips fingerprint like any other sessions-half change. The projection is
/// already done by then, so this is only the split-and-serialize, which is
/// what makes the owner partitioning testable without spawning a real PTY.
fn fingerprint_halves(spine: &dux_core::viewmodel::SpineView) -> (String, String) {
    // Exhaustive over the owner kinds: a new kind must decide which coarse event
    // its churn belongs to instead of silently signalling nothing.
    let (session_terminals, project_terminals): (Vec<_>, Vec<_>) =
        spine.terminals.iter().partition(|t| match &t.owner {
            dux_core::viewmodel::TerminalOwnerView::Session { .. }
            // Owned by nothing, so it belongs to neither half naturally and one
            // has to be chosen. It fires the sessions event, which is
            // where the flat sidebar list's churn already goes; see the note on
            // `fingerprint_halves`.
            | dux_core::viewmodel::TerminalOwnerView::Standalone { .. } => true,
            dux_core::viewmodel::TerminalOwnerView::Project { .. } => false,
        });
    let projects = serde_json::to_string(&(&spine.projects, &project_terminals))
        .unwrap_or_else(|_| "[]".to_string());
    let sessions = serde_json::to_string(&(&spine.sessions, &session_terminals))
        .unwrap_or_else(|_| "[]".to_string());
    (projects, sessions)
}

/// Build the spine the web layer actually serves: the engine's projection with
/// the current PTY input owners stamped onto each owned agent tab. The check
/// builds this ONCE per pass and derives both the fingerprint compare and the
/// cached `/spine` JSON from the same built value, so the served document
/// always matches what was fingerprinted (two separate builds could straddle a
/// concurrent claim and disagree). An ownership flip therefore moves the
/// sessions fingerprint and fires `sessions.changed` exactly like any
/// engine-side spine mutation. See
/// [`dux_core::viewmodel::AgentTabView::input_owner`] for why the engine
/// cannot fill this itself.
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
        // The spine carries terminals in one flat collection, so publishing
        // their ownership is one more loop over the same snapshot. See
        // [`overlay_terminal_input_owners`] for the cost this accepts.
        overlay_terminal_input_owners(&mut spine.terminals, &map);
    }
    (spine, owners_epoch)
}

/// The pure half of the overlay: stamp the driver of ONE session's row onto
/// every tab of it, the first tab included. A device drives a whole row, so
/// every tab reports the same owner, the ones no socket has opened included.
/// Companion terminal ownership IS published now, by
/// [`overlay_terminal_input_owners`]: a terminal pane's take-over card consumes
/// it to tell a stale driver name from a fresh one. Shared by [`owned_spine`] and the `Spine`/`Session` request arms in
/// [`handle_request`], so every web-served read of a session agrees about who
/// owns its tabs.
///
/// Companion terminals are overlaid separately, by
/// [`overlay_terminal_input_owners`], because they live in the spine's own flat
/// collection rather than under a session.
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
            // Stringified so the wire shape matches the `pty.owner` handover
            // frames' `owner` field, which is what the client compares its own
            // PTY-socket ids against.
            tab.input_owner = Some(record.conn_id.to_string());
            tab.input_owner_device.clone_from(&record.device);
        }
    }
}

/// The terminal half of the overlay: stamp onto every terminal the driver of
/// its row, which is its agent's for an agent's terminal and its terminal
/// row's, the same for every tab, for a project or standalone terminal.
///
/// THE COST, accepted deliberately: an ownership flip on a terminal now moves
/// the spine fingerprint and fires `sessions.changed`, exactly as it already
/// does for an agent tab. It buys the browser the one fact it cannot derive,
/// which device is driving a terminal, so a terminal pane's take-over card can
/// tell a stale driver name from a fresh one.
fn overlay_terminal_input_owners(
    terminals: &mut [dux_core::viewmodel::TerminalView],
    owners: &std::collections::HashMap<dux_core::pty_owners::RowKey, OwnerRecord>,
) {
    for terminal in terminals {
        let agent = match &terminal.owner {
            dux_core::viewmodel::TerminalOwnerView::Session { session_id } => {
                Some(session_id.as_str())
            }
            dux_core::viewmodel::TerminalOwnerView::Project { .. }
            | dux_core::viewmodel::TerminalOwnerView::Standalone { .. } => None,
        };
        let terminal_row = terminal.row.as_ref().map(|row| row.id.as_str());
        // A terminal still standing alone answers for itself, as the
        // registry does.
        let row = dux_core::pty_owners::RowKey::of(&terminal.id, agent, terminal_row);
        let alone = dux_core::pty_owners::RowKey::Terminal(terminal.id.clone());
        if let Some(record) = owners.get(&row).or_else(|| owners.get(&alone)) {
            terminal.input_owner = Some(record.conn_id.to_string());
            terminal.input_owner_device.clone_from(&record.device);
        }
    }
}

/// The revision of the seed document built at loop start. The watch channel
/// holds `None` until then, so no revision value is reserved as a sentinel.
const FIRST_WORKSPACE_REV: u64 = 1;

/// The workspace document as BOTH of its consumers read it: one cached
/// serialization with its revision already inside the JSON, plus that revision
/// broken out so the push frame can carry it without parsing the body.
///
/// The revision is minted at the single place that rewrites the cache
/// ([`SpineCheck::maybe_check`]), which is also the only place in the process
/// that knows the document actually changed. Embedding it at serialization time
/// rather than splicing it per consumer is what makes a fetched body and a
/// pushed frame orderable against each other: they are the same bytes, carrying
/// the same number, however the client came by them.
pub(crate) struct WorkspaceDoc {
    /// Monotonic within one run of the server, starting at 1. It says nothing
    /// across restarts, which is exactly why the client resets what it has
    /// applied whenever its events socket reopens.
    pub(crate) rev: u64,
    /// The serialized document, `rev` field included. `Arc<str>` because every
    /// connected client is handed the same bytes on every change; re-serializing
    /// per connection is the cost this whole change exists to remove.
    pub(crate) json: Arc<str>,
}

/// Serialize one workspace document with `rev` and `owners_epoch` as top-level
/// fields alongside the spine's own fields. Flattening keeps every existing
/// field exactly where it was, so both are purely additive to the REST body.
///
/// A serialization failure cannot happen for this type, but if it ever did, the
/// fallback still carries the rev: a client that applies an empty document is
/// merely stale, while a client that applies a document whose rev it cannot
/// order would be wrong.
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

/// Loop-local state for the change-gated spine check and its self-healing
/// backstop. Holds the last-seen fingerprints of the two spine halves, the cached
/// whole-spine JSON for `GET /api/v1/workspace`, the version values last compared
/// against, and the backstop tick accumulator.
///
/// The gate's job is to skip the (relatively expensive) project + serialize on
/// idle intervals: it runs the [`owned_spine`] build + [`fingerprint_halves`] only when a change signal moved
/// since the last check, or the backstop fired. The fingerprint compare remains
/// the PRECISE emit gate (it never emits a coarse event for an unchanged half),
/// so the version signals only need to be a conservative "something might have
/// changed" hint, never a false negative for a covered mutator.
struct SpineCheck {
    prev_projects_fp: String,
    prev_sessions_fp: String,
    /// The cached workspace document: the `GET /api/v1/workspace` body and the
    /// pushed frame's payload, one serialization, rebuilt only when a half
    /// actually changes or the ownership epoch moves.
    doc: Arc<WorkspaceDoc>,
    /// The ownership epoch `doc` is stamped with. Unchanged owners are restamped
    /// when it moves, or a browser would ignore them as older than a handover it heard.
    doc_owners_epoch: u64,
    /// The `mutation_version` value at the last fingerprint compare.
    last_checked_mutation: u64,
    /// The `streaming_version` value at the last fingerprint compare.
    last_checked_streaming: u64,
    /// The input-ownership generation ([`PtySizeOwners::ownership_generation`])
    /// at the last fingerprint compare. Ownership lives outside the engine, so
    /// neither `mutation_version` nor `streaming_version` can observe a claim
    /// or a disconnect release; this third signal is what opens the gate for
    /// them. It moves ONLY on take-over/first-claim/release, never on
    /// ordinary keystrokes, so publishing ownership does not churn the spine
    /// per write.
    last_checked_ownership: u64,
    /// Ticks accumulated toward the next backstop fire. Counted in real ticks
    /// (incremented by [`SPINE_CHECK_TICK_INTERVAL`] per call, since
    /// [`SpineCheck::maybe_check`] runs once per interval) and reset when the
    /// backstop fires.
    ticks_since_backstop: u32,
    /// Test-only count of how many times the gate actually ran the serialize.
    /// This is the seam that lets a test assert "idle intervals serialized zero
    /// times" as a positive fact rather than inferring it from "no event fired".
    #[cfg(test)]
    fp_call_count: u64,
}

impl SpineCheck {
    /// Build the seed state and publish the seed document. Publishing here (not
    /// on the first change) is what lets a client that connects before anything
    /// has happened be handed a real document instead of waiting for the first
    /// mutation.
    fn new(
        engine: &Engine,
        owners: &PtySizeOwners,
        workspace_tx: &watch::Sender<Option<Arc<WorkspaceDoc>>>,
    ) -> Self {
        // Read the generation BEFORE building the spine: a claim landing in
        // between then reads as newer than what was fingerprinted, so the next
        // check re-runs rather than missing it until the backstop.
        let last_checked_ownership = owners.ownership_generation();
        // ONE build feeds both the fingerprints and the cache (see `owned_spine`).
        let (spine, doc_owners_epoch) = owned_spine_at(engine, owners);
        let (prev_projects_fp, prev_sessions_fp) = fingerprint_halves(&spine);
        let doc = Arc::new(WorkspaceDoc {
            rev: FIRST_WORKSPACE_REV,
            json: serialize_workspace(FIRST_WORKSPACE_REV, doc_owners_epoch, &spine),
        });
        // `send_replace`, not `send`: `watch::Sender::send` fails and DROPS the
        // value when no receiver is alive, and the only long-lived receiver is
        // the one the handle holds, which may not exist yet in a test.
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

    /// Called once per [`SPINE_CHECK_TICK_INTERVAL`] ticks. Runs the fingerprint
    /// compare (the serialize) only when `mutation_version` or `streaming_version`
    /// moved since the last check, OR the slow backstop fired. On a real change to
    /// either half, sends the matching coarse [`SpineChange`] and rebuilds the
    /// cached spine JSON, which a moved ownership epoch alone also rebuilds.
    /// Idle intervals return immediately, doing zero work.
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
        self.last_checked_mutation = mutation_version;
        self.last_checked_streaming = streaming_version;
        self.last_checked_ownership = ownership_generation;
        if backstop {
            self.ticks_since_backstop = 0;
        }
        #[cfg(test)]
        {
            self.fp_call_count += 1;
        }

        // ONE build feeds both the fingerprints and (below) the cache, so the
        // served JSON can never describe a different ownership snapshot than
        // the fingerprint that gated its `sessions.changed`.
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
        // Rebuild the cached workspace document only when a half actually
        // changed or the ownership epoch moved (see `doc_owners_epoch`), so the
        // common case (no change) skips the full serialization.
        // This is the one chokepoint that rewrites the cache, so it is also
        // where the revision is minted and where the document is published to
        // every connected client. An idle interval publishes nothing at all: a
        // client's applied revision only ever moves because the document did.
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

/// Track each agent's `is_agent_streaming()` value and bump `*streaming_version`
/// on any transition. The streaming flag is time-derived (it flips to `false`
/// once [`dux_core::engine::AGENT_STREAMING_WINDOW`] elapses with no new output),
/// so a mutation counter cannot observe it: this poll is the only way the gate
/// learns the `working` projection changed.
///
/// O(1)-per-agent and allocation-free on the hot path: it walks the existing
/// `pty_activity` map (the complete set of possibly-streaming sessions, since an
/// agent with no recent activity is never streaming), compares against the carried
/// `prev_streaming` map, and bumps on a differing or first-seen value. Entries
/// for agents that left `pty_activity` (session teardown, prune) are dropped via
/// `retain` so the map cannot grow without bound. No sort, no per-tick `Vec`.
fn poll_streaming_transitions(
    engine: &Engine,
    prev_streaming: &mut std::collections::HashMap<String, bool>,
    streaming_version: &mut u64,
) {
    for session_id in engine.pty_activity.keys() {
        let now = engine.is_agent_streaming(session_id);
        match prev_streaming.get(session_id) {
            Some(&was) if was == now => {}
            _ => {
                *streaming_version = streaming_version.wrapping_add(1);
                prev_streaming.insert(session_id.clone(), now);
            }
        }
    }
    if prev_streaming.len() > engine.pty_activity.len() {
        prev_streaming.retain(|id, _| engine.pty_activity.contains_key(id));
    }
}

/// Bump `*version` whenever the engine's needs-attention set changed since the
/// last tick, so a set or clear opens the change-gated spine check promptly (the
/// `needs_attention` projection is event-derived and a coarse mutation counter
/// otherwise wouldn't see it flip). The serialized-spine fingerprint remains the
/// precise emit gate; this only opens the door. The set is small (usually empty),
/// so the comparison and occasional clone are cheap.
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
        // A terminal socket's own traffic, gated by the ownership record itself
        // where it types or resizes. A terminal is running for as long as it
        // exists, so a socket on one starts nothing.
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
        | EngineRequest::SlotTabId(..)
        | EngineRequest::CreateAgentBranchPlan(..)
        | EngineRequest::SessionWorktree(..)
        | EngineRequest::SessionBranchDeleteInputs(..)
        | EngineRequest::RenamePushedProbe(..)
        | EngineRequest::StandaloneFolder(..)
        | EngineRequest::NewFolderLookup(..)
        | EngineRequest::SessionGitAccess(..)
        | EngineRequest::ManagedWorkingCopies(..)
        | EngineRequest::RecordManagedWorktreeStatus(..)
        | EngineRequest::SessionMissingDirectoryReason(..)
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
        | EngineRequest::CreatedSessionForOp(..)
        | EngineRequest::PullRequestBranches(..)
        | EngineRequest::NextChangesRev(..)
        | EngineRequest::EditorDefault(..)
        | EngineRequest::BrowseStartDir(..)
        | EngineRequest::StandaloneShortcutInputs(..)
        | EngineRequest::RefreshChangedFiles(..)
        | EngineRequest::ProjectWorktreeInputs(..)
        | EngineRequest::WireAdmissionRefusal(..)
        | EngineRequest::AdmitManagerRemoval { .. }
        | EngineRequest::AdmitLeftoverRemoval { .. }
        | EngineRequest::DestructiveCheck(..)
        | EngineRequest::PullRequestResolutionInputs(..)
        | EngineRequest::SessionStartupLogContext(..)
        | EngineRequest::ProjectStartupLogContext(..)
        | EngineRequest::FirstLoadInputs(..)
        | EngineRequest::MarkVersionSeen(..)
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
    asker.refuse(sentence.clone());
    match req {
        EngineRequest::CreateTerminal(_, _, _, reply)
        | EngineRequest::CreateTerminalRowTab(_, _, _, reply)
        | EngineRequest::CreateAgentTab(_, _, _, _, reply) => answer(reply, Err(sentence)),
        EngineRequest::StartAgentTab(_, _, _, reply) => answer(reply, Err(sentence)),
        EngineRequest::AdmitRowChange(_, _, reply) => answer(reply, Err(sentence)),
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
    engine.current_origin = origin.scope;
    let result = match origin.operation {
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
        if e.downcast_ref::<dux_core::engine::RowDriven>().is_some() {
            origin.asker.refuse(e.to_string());
        }
        WireError {
            attached: e
                .downcast_ref::<dux_core::engine::Attached>()
                .map(|attached| attached.blockers.clone()),
            internal: e
                .downcast_ref::<dux_core::wire::PersistenceError>()
                .is_some(),
            message: e.to_string(),
        }
    });
    engine.current_origin = StatusScope::All;
    engine.dispatch_policy = None;

    if result.is_ok() && mutates_config {
        let _ = config_reload_tx.send(());
    }
    if let Ok(outcome) = &result {
        for status in outcome.status.iter().chain(outcome.settled.iter()) {
            if for_every_surface && status.scope == StatusScope::All {
                status_tx.keep_for_terminal(status);
            }
            let _ = status_tx.send(status.clone());
        }
    }
    let _ = reply.send(result);
}

fn handle_attach_pull_request(
    engine: &mut Engine,
    session_id: &str,
    raw: &str,
    origin: StatusScope,
    reply: oneshot::Sender<Result<OperationView, String>>,
    status_tx: &mut StatusEmitter,
) {
    engine.current_origin = origin;
    let result = engine.dispatch_attach_pull_request(session_id, raw);
    engine.current_origin = StatusScope::All;
    let result = match result {
        Ok((op_id, pending)) => {
            // The record waits on the attach's own key, so the final the
            // lookup ends in finishes it at the emitter. Opened before the
            // busy goes out, so nothing the attach raises lands first.
            engine.open_operation(&op_id, OperationKind::PrAttach);
            for status in
                dux_core::wire::wire_statuses_from_reaction(&EventReaction::Status(pending))
            {
                let _ = status_tx.send(status);
            }
            engine
                .operations
                .peek(&op_id, Instant::now())
                .ok_or_else(|| MISSING_OPERATION_RECORD.to_string())
        }
        Err(error) => Err(error.to_string()),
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
    /// [`dux_core::config_write::read_token`] of the file as read (or of "no
    /// file"). The save is refused unless the file still matches it.
    pub(crate) token: String,
}

/// Why a raw config save did not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawWriteError {
    /// The file changed since the editor read it (a `dux config set`, a ban,
    /// another editor), so saving would undo that change. Nothing was written;
    /// the browser offers to reload the file or keep editing.
    Changed(String),
    /// Anything else: no token, invalid TOML, a change the editor may not
    /// make, an IO failure.
    Refused(String),
}

impl std::fmt::Display for RawWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed(message) | Self::Refused(message) => f.write_str(message),
        }
    }
}

/// What the raw editor is told when the file moved under it.
// backtick-ok: an HTTP refusal of the raw config editor's save, not a status.
const RAW_CONFIG_CHANGED: &str = "config.toml changed on disk since you opened it (a `dux \
     config set`, a blocked address, or another editor), and saving would undo that change, \
     so nothing was saved. Reload the file to see it as it is now (your edits here are \
     discarded), or keep editing and copy what you need first.";

fn read_raw_config(engine: &Engine) -> Result<RawConfig, String> {
    match std::fs::read_to_string(&engine.paths.config_path) {
        Ok(raw) => Ok(RawConfig {
            token: dux_core::config_write::read_token(Some(&raw)),
            content: raw,
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(RawConfig {
            content: dux_core::config_write::render_config_plain(&engine.config),
            token: dux_core::config_write::read_token(None),
        }),
        Err(error) => Err(format!("Could not read config.toml: {error}")),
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
    // `true` when a raw `config.toml` write (Monaco "Save") has landed on disk but
    // has NOT been adopted into `engine.config` yet, i.e. disk is ahead of memory.
    // Set by the WriteRawConfig path; cleared whenever memory is reconciled with
    // disk (an explicit reload, or the reconcile below before a config-static
    // mutation). Loop-local because only the web surface writes raw config.
    config_disk_ahead: &mut bool,
    // The shared input-ownership registry, so the `Spine` and `Session` reads
    // carry the same `input_owner` overlay the cached `/spine` document does.
    // Without it the REST list/single reads would permanently answer "unowned"
    // while `/spine` names an owner.
    input_owners: &PtySizeOwners,
) {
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
        EngineRequest::TakeLateStatusFinals(reply) => answer(reply, status_tx.take_late_finals()),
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
        // The engine gates on the id resolving to a real agent tab, so a
        // companion-terminal id or a stale/bogus id is a harmless no-op and
        // `agent_viewed` never accumulates junk entries.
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
            let folders = engine
                .admit_write(&change)
                .map_err(|driven| driven.to_string());
            engine.dispatch_policy = None;
            answer(reply, folders);
        }
        EngineRequest::SlotTabId(session_id, reply) => {
            answer(reply, slot_tab_id(engine, &session_id));
        }
        EngineRequest::TabSession(tab_id, reply) => answer(reply, tab_session(engine, &tab_id)),
        EngineRequest::CreateAgentBranchPlan(project_id, name, reply) => {
            handle_create_agent_branch_plan(engine, &project_id, name, reply);
        }
        EngineRequest::PtyKeyForPaneId(pane_id, reply) => {
            answer(reply, engine.pty_key_for_pane_id(&pane_id));
        }
        EngineRequest::FileDropDestination(pty_id, reply) => {
            answer(reply, engine.file_drop_destination(&pty_id));
        }
        EngineRequest::FileDropTreeDestination(pty_id, dir, reply) => {
            answer(reply, engine.file_drop_tree_destination(&pty_id, &dir));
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
                            }
                        })
                });
            answer(reply, folder);
        }
        EngineRequest::NewFolderLookup(name, reply) => {
            answer(reply, engine.new_folder_lookup(&name));
        }
        EngineRequest::PullRequestBranches(session_id, reply) => {
            answer(
                reply,
                engine
                    .pull_request_branches(&session_id)
                    .map_err(|err| format!("{err:#}")),
            );
        }
        EngineRequest::NoteChangedFilesOutcome(session_id, outcome) => {
            engine.post_changed_files_outcome(&session_id, outcome);
        }
        EngineRequest::RecordOfferedBranches(session_id, names) => {
            engine.record_offered_branches(&session_id, &names);
        }
        EngineRequest::PostStatus(status) => engine.post_status(status),
        EngineRequest::SessionMissingDirectoryReason(session_id, reply) => {
            answer(reply, missing_directory_reason(engine, &session_id));
        }
        EngineRequest::SessionGitAccess(session_id, reply) => {
            answer(reply, session_git_access(engine, &session_id));
        }
        EngineRequest::ManagedWorkingCopies(session_ids, reply) => {
            answer(reply, engine.managed_working_copies(&session_ids));
        }
        EngineRequest::RecordManagedWorktreeStatus(session_id, status, reply) => {
            answer(
                reply,
                engine.record_managed_worktree_status(&session_id, status),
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
        EngineRequest::CreatedSessionForOp(op_id, reply) => {
            answer(reply, engine.created_session_for_op(&op_id));
        }
        EngineRequest::NextChangesRev(session_id, reply) => {
            answer(reply, next_changes_rev(engine, &session_id));
        }
        EngineRequest::EditorDefault(reply) => answer(reply, engine.config.editor.default.clone()),
        EngineRequest::BrowseStartDir(reply) => answer(reply, browse_start_dir(engine)),
        EngineRequest::StandaloneShortcutInputs(reply) => {
            answer(reply, engine.standalone_shortcut_inputs());
        }
        // Spawn the off-thread refresh unconditionally. If this worktree is
        // not the currently-watched one, the resulting `ChangedFilesReady`
        // (worktree-tagged) is dropped by `events.rs`. In practice the git
        // HTTP handler only refreshes the worktree it just mutated, which is
        // normally the watched one.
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
            branch,
            reply,
        } => answer(
            reply,
            engine.admit_manager_removal(&project_id, &path, branch),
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
        EngineRequest::WireAdmissionRefusal(command, reply) => {
            answer(reply, engine.wire_admission_refusal(&command));
        }
        EngineRequest::SessionStartupLogContext(session_id, reply) => {
            answer(reply, session_startup_log_context(engine, &session_id));
        }
        EngineRequest::ProjectStartupLogContext(project_id, reply) => {
            answer(reply, project_startup_log_context(engine, &project_id));
        }
        EngineRequest::ReadRawConfig(reply) => answer(reply, read_raw_config(engine)),
        EngineRequest::WriteRawConfig(content, token, reply) => {
            let written =
                write_raw_config_on_engine(engine, &content, token.as_deref(), config_disk_ahead);
            answer(reply, written);
        }
        EngineRequest::FirstLoadInputs(reply) => answer(reply, first_load_inputs(engine)),
        EngineRequest::MarkVersionSeen(version, reply) => {
            answer(reply, mark_version_seen(engine, &version));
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

/// Create a terminal for `owner`, followed by `ticket` when the client follows
/// it. Headless spawn: seed a default 24x80 and let the first attaching client
/// resize the PTY to its real viewport.
fn create_owned_terminal(
    engine: &mut Engine,
    owner: &dux_core::model::TerminalOwner,
    ticket: Option<&OperationTicket>,
) -> Result<(String, String), String> {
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
) -> Result<(String, String), String> {
    let Some(owner) = engine
        .terminal_rows
        .get(row_id)
        .map(|row| row.owner.clone())
    else {
        return engine
            .create_terminal_row_tab(row_id, 24, 80)
            .map_err(|e| e.to_string());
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
) -> Result<(String, String), String> {
    if let Some(ticket) = ticket {
        engine.open_operation(&ticket.id, ticket.kind);
    }
    let owner = dux_core::model::TerminalOwner::Session(session_id.to_string());
    let res = engine
        .admit(
            ticket.map(|ticket| ticket.id.as_str()),
            &engine.inside_admission(&owner),
        )
        .map_err(|e| e.to_string())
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
) -> Result<(), String> {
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
        Err(in_the_way) => Err(in_the_way.to_string()),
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

/// Which session owns this EXTRA tab.
///
/// Slot-ness is asked of the resolver rather than inferred from "the slot tab
/// has no `agent_tabs` row", which is a fact about today's storage shape. The
/// per-tab route accepts the slot tab and reaches its PTY; the exclusion here
/// is only about the stored-owner lookup, since the slot tab's owner is not
/// stored, it is resolved. Callers that must accept the slot tab ask
/// `is_slot_tab` first (the tab PTY socket and the REST tab verbs all do).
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

/// Why an agent's directory is gone, if it is. Refreshed off-thread for the
/// same reason the git access is: this call answers with the previous verdict
/// and the next one sees the new answer, with no git subprocess on the engine
/// thread.
fn missing_directory_reason(engine: &mut Engine, session_id: &str) -> Option<String> {
    engine.spawn_folder_repo_probe(session_id);
    engine.missing_directory_reason(session_id)
}

/// What git may do in an agent's folder. Refresh first: the probe is
/// off-thread, so this call answers with the previous verdict and the next one
/// sees the new answer. That is how a folder that became a repository is
/// noticed when the changes panel opens, with no git subprocess on the engine
/// thread.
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

/// One session's view with the same input-owner overlay as the spine (see
/// `owned_spine`), so the single-session read agrees with `/spine` about who is
/// driving each tab, and the terminals it owns.
fn session_with_terminals(
    engine: &Engine,
    input_owners: &PtySizeOwners,
    id: &str,
) -> Option<(
    dux_core::viewmodel::SessionView,
    Vec<dux_core::viewmodel::TerminalView>,
)> {
    engine.session_view(id).map(|mut session| {
        overlay_session_input_owners(&mut session, &input_owners.input_owner_records_snapshot().0);
        let terminals =
            engine.terminal_views_for_owner(dux_core::model::TerminalOwnerRef::Session(id));
        (session, terminals)
    })
}

/// The next changed-files revision for a session, through the single
/// chokepoint over the engine's SQLite connection. On a DB error it falls back
/// to 0 (a non-advancing rev), which the client's `rev >=` apply guard treats as
/// a redundant refetch rather than a crash; the error is logged for diagnosis.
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
        gh_available: engine.pr_agent_command_available(),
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
            busy: engine.busy_folders(),
        })
}

/// Where an agent's startup-command logs live. A standalone agent has no
/// project, so it has no startup-command log directory either: startup
/// commands are a project's worktree provisioning step.
fn session_startup_log_context(
    engine: &Engine,
    session_id: &str,
) -> Option<(dux_core::config::DuxPaths, String)> {
    engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .and_then(|session| {
            session
                .project_id()
                .map(|project_id| (engine.paths.clone(), project_id.to_string()))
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
        .map_err(|err| format!("could not record the version as seen: {err:#}"))
}

/// Why the raw config editor refused an edit that sets, changes or clears the
/// web password.
// backtick-ok: an HTTP refusal of the raw config editor's save, not a status.
const PASSWORD_EDIT_REFUSAL: &str = "The web password cannot be set, changed or removed \
     from the config editor, so nothing was written. Change it from Preferences, which asks \
     for the current password, or with `dux config set server.auth.password` on the machine \
     dux runs on, and keep password_hash as it is in this edit.";

/// Validate and persist a raw `config.toml` edit from the web Monaco editor, on
/// the engine thread. Runs as a free function (not an inline closure) so the `?`
/// short-circuits read cleanly.
///
/// "Save" PERSISTS but does NOT apply: the new file is written verbatim and left
/// on disk, but `engine.config` is intentionally NOT reloaded and no
/// `config.changed` is emitted, so the running app keeps its current settings
/// until the user explicitly runs "Reload config". This is deliberate: some
/// settings (the `[server]` perimeter, the port) only take effect at restart, so
/// silently adopting an edit on save would be surprising and, for those, a no-op
/// that hides the need to restart. Reload is the single apply point.
///
/// Because memory is now behind disk, `*config_disk_ahead` is set so the next
/// config-static mutation reconciles first and cannot clobber the saved edits
/// (see the `ApplyWire` handler). On any failure nothing is written and the flag
/// is left untouched.
fn write_raw_config_on_engine(
    engine: &mut Engine,
    content: &str,
    token: Option<&str>,
    config_disk_ahead: &mut bool,
) -> Result<(), RawWriteError> {
    let Some(token) = token else {
        return Err(RawWriteError::Refused(
            "This save carries no proof of what it read, so it could undo a change made since. \
             Reopen the config editor and save again."
                .to_string(),
        ));
    };
    write_raw_config_checked(engine, content, token, config_disk_ahead)
}

/// [`write_raw_config_on_engine`] once the save's token is in hand.
fn write_raw_config_checked(
    engine: &mut Engine,
    content: &str,
    token: &str,
    config_disk_ahead: &mut bool,
) -> Result<(), RawWriteError> {
    let refused = RawWriteError::Refused;
    dux_core::config::validate_config_str(content)
        .map_err(|e| refused(format!("config.toml is not valid: {e}")))?;
    // Every guard below judges the file as a start would load it, with the
    // load migrations applied (decided, after review): a deprecated
    // `[server] bind` becomes `host` on the next start, so judging the text
    // as written would let it change the host past this guard.
    let parsed = dux_core::config::effective_config_from_text(content)
        .map_err(|e| refused(format!("config.toml is not valid: {}", e.reason())))?;
    // The web editor must not silently weaken the server perimeter, so both
    // halves of it stay a terminal-side edit. `host` binds once and needs a
    // restart; `allowed_hosts` is read live by the Host guard and a reload
    // applies it, so its refusal names the reload rather than a restart nobody
    // needs.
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
    // Flush pending managed writes so a coalesced lazy save cannot clobber the
    // raw write, then persist the user's text verbatim, but only after checking,
    // under the config write lock and against the file as it is NOW, that it
    // leaves the web password exactly as it is. The editor is a page anyone the
    // login lets in can use; setting, changing or clearing the password needs
    // the current one (Preferences) or the machine itself (`dux config set`).
    // Checked against the file rather than memory, so a `dux config set` that
    // landed before its reload is the password the edit must keep.
    engine.config_writer.flush();
    let running_hash = engine.config.server.auth.password_hash.clone();
    let new_hash = parsed.server.auth.password_hash.clone();
    dux_core::config_write::replace_config_file(&engine.paths.config_path, |current| {
        // The save carries proof of what it read; a file that moved since
        // (a `dux config set`, a ban, another editor) is not overwritten.
        if dux_core::config_write::read_token(current) != token {
            anyhow::bail!(RAW_CONFIG_CHANGED);
        }
        let current_hash = current
            .and_then(|raw| dux_core::config::auth_section_of(raw).ok())
            .map_or(running_hash, |auth| auth.password_hash);
        if new_hash != current_hash {
            anyhow::bail!(PASSWORD_EDIT_REFUSAL);
        }
        Ok((content.to_string(), ()))
    })
    // Don't leak the absolute config-dir path to the client: return the
    // underlying error without the path-annotated context.
    .map_err(|e| {
        let cause = e.root_cause().to_string();
        if cause == RAW_CONFIG_CHANGED {
            RawWriteError::Changed(cause)
        } else if cause == PASSWORD_EDIT_REFUSAL {
            refused(cause)
        } else {
            refused(format!("Could not write config.toml: {cause}"))
        }
    })?;
    // Persist-only: the file is on disk, but the running config is left as-is so
    // nothing applies until an explicit reload. Mark disk as ahead of memory so a
    // later config-static mutation reconciles before its wholesale patch (which
    // would otherwise serialize the stale in-memory config over these edits).
    *config_disk_ahead = true;
    Ok(())
}

/// Why a PTY subscribe onto a tab whose last run failed is refused, in the words
/// the user gets. The socket's own close carries a fixed code and a fixed reason
/// (the client keys its do-not-retry rule off the code), so this sentence reaches
/// the user as a keyed status instead, which the web renders as a toast.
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

/// A tab is being looked at: a pane on screen subscribed to it, or a pane
/// mounted off screen came on screen. Answers which pull-request check it
/// started, or `None` for an id that names no agent tab (a terminal).
///
/// Looking at an agent's PTY foregrounds it, so its PR status is refreshed.
/// What is looked at is always a TAB id (a slot tab's or an extra tab's), never
/// a session id, so the owning session is resolved first. Only a GENUINE focus
/// change gets the tight foreground refresh; a reconnect/remount of the
/// already-focused agent falls back to the normal background cadence, so socket
/// blips don't re-poll `gh` (mirrors the TUI's `previously_watched` gate).
///
/// It is also the web's "looking at it" signal for attention: the flag is
/// cleared and briefly suppressed, stamped on the TAB id, not the owning
/// session, and gated on the id resolving to a real tab so a stale deep link, a
/// race, or a retry can never leak an `agent_viewed` entry that is never
/// cleaned up. Typing then keeps it cleared via `note_pty_input` on `WritePty`,
/// and the client's periodic viewed ping keeps it down while foregrounded.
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

/// Handle a `SubscribePty` request. If the provider already exists, reply
/// immediately. Otherwise launch/resume the real agent provider and defer the
/// reply via a `PendingSubscribe` until the provider comes up (or times out).
fn handle_subscribe(
    engine: &mut Engine,
    pending: &mut Vec<PendingSubscribe>,
    last_pr_foregrounded: &mut Option<String>,
    status_tx: &mut StatusEmitter,
    Subscribe { tab_id, viewed }: Subscribe,
    reply: oneshot::Sender<Result<PtySubscription, String>>,
) {
    // A pane mounted off screen is not looking at its tab: it must neither
    // clear the tab's attention nor pull it into the foreground PR cadence,
    // here or on any of its reconnects. Coming on screen is `PtyShown`.
    if viewed == PaneVisibility::OnScreen {
        note_tab_looked_at(engine, last_pr_foregrounded, &tab_id);
    }
    if let Some(client) = engine.providers.get(TabIdRef::new(&tab_id)) {
        let _ = reply.send(Ok(client.subscribe_with_repaint()));
        return;
    }
    // Subscribing force-launches a dormant tab deliberately: it is how selecting
    // an agent starts it in one click. It must not start a tab whose last run
    // FAILED, though, or one that cannot come up relaunches on every passive
    // attach (a retrying socket, a second browser with the pane open) with
    // nothing the user can do. Only the passive path is refused: the explicit
    // start route clears the verdict first, so a press still works.
    //
    // The socket close cannot carry the why (its code is the client's
    // do-not-retry rule and its reason is fixed), so the sentence rides the keyed
    // status controller instead, keyed on the tab in the same `tab-launch-<id>`
    // family a launch failure uses, so a second refused attach replaces the toast
    // rather than stacking another one.
    if engine.tab_last_run_failed(&tab_id) {
        let _ = status_tx.send(
            WireStatus::new("warning", last_run_failed_refusal())
                .with_key(format!("tab-launch-{tab_id}")),
        );
        let _ = reply.send(Err(last_run_failed_refusal()));
        return;
    }
    // Nor a tab a working-copy recreate is about to start again: its old
    // process is still shutting down, and the restart starts it once that has
    // gone. Said the same way, for the same reason.
    if let Some(refusal) = engine.restart_launch_refusal(TabIdRef::new(&tab_id)) {
        let _ = reply.send(Err(refusal.to_string()));
        let _ = status_tx
            .send(WireStatus::new("info", refusal).with_key(format!("tab-launch-{tab_id}")));
        return;
    }
    // Nor a tab another change holds, directly or through its agent, so an open
    // pane cannot undo a stop in flight. Joining a running launch starts nothing.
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
            let _ = reply.send(Err(e));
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
) -> Result<(String, String), String> {
    if let Some(ticket) = ticket {
        engine.open_operation(&ticket.id, ticket.kind);
    }
    // Refused while another change holds the agent or project it opens in.
    let admitted = engine.admit(
        ticket.map(|ticket| ticket.id.as_str()),
        &engine.inside_admission(owner),
    );
    let res = admitted
        .map_err(|e| e.to_string())
        .and_then(|()| create(engine).map_err(|e| e.to_string()));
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

/// Resolve `provider` (or the session's project default) and create a Support
/// tab, replying `(tab_id, provider)`. Mirrors the `create_terminal` direct
/// return: the launch is dispatched fire-and-forget inside `Engine::create_tab`.
fn create_agent_tab_inner(
    engine: &mut Engine,
    session_id: &str,
    provider: Option<String>,
) -> Result<(String, String), String> {
    let session = engine
        .sessions
        .iter()
        .find(|s| s.id == session_id)
        .cloned()
        .ok_or_else(|| format!("unknown session {session_id}"))?;
    let provider = match provider {
        Some(p) => {
            if !engine.config.providers.commands.contains_key(&p) {
                return Err(dux_core::provider::provider_not_configured(&p));
            }
            dux_core::model::ProviderKind::new(p)
        }
        // The single-source new-tab default: the owning project's provider,
        // else the global config default (`Engine::default_provider_for_new_tab`,
        // shared with the TUI).
        None => engine.default_provider_for_new_tab(session.project_id()),
    };
    let provider_str = provider.as_str().to_string();
    let tab_id = engine
        .create_tab(session_id, provider, (24, 80))
        .map_err(|e| e.to_string())?;
    Ok((tab_id, provider_str))
}

/// Launch (or resume) the real provider for a subscribed id. The id names either
/// a session's slot tab or one of its extra tabs; either is resume-eligible
/// per-provider (see `tab_resume_decision`).
/// The provider is NOT inserted here: the dispatched launch runs in a background
/// worker and the provider appears later via the worker-event drain
/// (`process_agent_launch_ready`). The caller's `PendingSubscribe` waits for it.
/// This subscribe-launches path is the web "start a dormant extra tab" action.
fn launch_agent(engine: &mut Engine, subscribed_id: &str) -> Result<(), String> {
    // A launch is already running for THIS id (session or tab): just wait for it.
    // The guard keys by the subscribed id, matching the tab-keyed in-flight lock.
    // Transport-facing: the subscribed id is a tab id (companion terminals ride
    // a different request), named here at the door.
    let subscribed_tab = TabIdRef::new(subscribed_id);
    if engine.is_in_flight(&InFlightKey::AgentLaunch(subscribed_tab.to_owned())) {
        return Ok(());
    }
    // session-slot tab: the subscribed id names some agent's first tab ->
    // resume-eligible reconnect.
    if let Some(session) = engine.session_for_slot_tab(subscribed_tab).cloned() {
        // Derive the message from the ACTUAL resume decision, not just
        // `should_resume_session`: a live same-provider extra tab downgrades the
        // session-slot launch to fresh (per-provider collision), and the toast
        // must not claim "Resumed" when the dispatch actually starts fresh.
        // The launch is for the agent's session-slot tab.
        let resume = engine.tab_resume_decision(
            &session,
            session.slot_tab_id(),
            &session.provider,
            dux_core::model::ConversationStart::Resume,
        );
        // Use the SAME completion message the TUI shows on reconnect-ready rather
        // than a static "attaching…" placeholder (which left the status line stuck).
        let status_message = engine.agent_reconnect_status_message(&session, resume);
        // A resumed pane clears, relaunches and streams the CLI's own banner, so
        // nothing is owed. A fresh one comes up empty and the sentence says why.
        let request = engine
            .build_agent_launch_request(
                session,
                resume,
                (24, 80),
                AgentLaunchKind::Reconnect { status_message },
            )
            .quiet_status_on(if resume.is_resume() {
                QuietSurfaces::BOTH
            } else {
                QuietSurfaces::LOUD
            });
        return dispatch_launch(engine, request);
    }
    // Extra tab: resolve the owning session + the tab's own provider and launch.
    // Resume is per-provider: reopening a dormant tab resumes that provider's
    // conversation when it is the sole live tab of that provider (see
    // `tab_resume_decision`). A tab-aware status message avoids the Main-only
    // `agent_reconnect_status_message` (which would name the wrong provider).
    let tab = engine
        .agent_tabs
        .get(subscribed_tab)
        .cloned()
        .ok_or_else(|| format!("unknown session {subscribed_id}"))?;
    // Refuse to (re)launch an extra tab into a session that is mid-deletion: its
    // worktree is about to be removed, so spawning a fresh provider there would
    // race `git::remove_worktree`. Mirrors the `closing_sessions` guard in
    // `Engine::create_tab`.
    if engine.closing_sessions.contains(&tab.session_id) {
        return Err(format!(
            "session {} is being deleted; not launching its tab",
            tab.session_id
        ));
    }
    // Resolution, the per-provider resume decision, the fresh/resumed wording,
    // and the request build are the single-source `dormant_tab_launch_request`
    // (shared with the TUI's `launch_focused_extra_tab`). The tab was just
    // resolved above, so `None` is unreachable, but map it to the same
    // unknown-tab error for safety.
    let request = engine
        .dormant_tab_launch_request(subscribed_id, (24, 80))
        .ok_or_else(|| format!("unknown session {subscribed_id}"))?;
    dispatch_launch(engine, request)
}

/// Run a built launch request through the dispatch chokepoint and turn a refusal
/// into an `Err`.
///
/// The chokepoint (`Command::DispatchAgentLaunch`) refuses a launch for a closing
/// session (or an in-flight collision) by returning `Ok(view { launched: false,
/// .. })`, not an `Err`. Ignoring `view.launched` swallows that refusal silently:
/// never logged, never surfaced, leaving `PendingSubscribe` to fail-fast later
/// with a generic "check dux.log" message and nothing in the log to check. Both
/// launch arms answer through here so neither can drift back into swallowing it.
fn dispatch_launch(engine: &mut Engine, request: AgentLaunchRequest) -> Result<(), String> {
    let reaction = engine
        .apply(Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .map_err(|e| e.to_string())?;
    if let EventReaction::DispatchAgentLaunchView(view) = &reaction
        && !view.launched
    {
        let message = view.status.as_ref().map_or_else(
            || "Agent launch was refused.".to_string(),
            |s| s.message.clone(),
        );
        return Err(message);
    }
    Ok(())
}

/// The startup log line announcing the auto-reopen sweep, counting the agents
/// it is about to relaunch.
fn auto_reopen_log_line(count: usize) -> String {
    let verb = if count == 1 { "was" } else { "were" };
    format!(
        "Auto-reopening {} that {verb} running when dux last exited...",
        dux_core::text::count_of(count, "agent")
    )
}

#[cfg(test)]
mod tests {
    /// A raw editor save as the editor makes it: read the file for its token,
    /// then save over what was read.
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

    /// A save the engine stopped answering about is neither saved nor not
    /// saved: it is the third outcome.
    #[tokio::test]
    async fn a_project_save_the_engine_never_answers_is_told_apart() {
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

        assert_eq!(answer, Err(ProjectSaveFailure::NoAnswer));
    }

    fn temp_paths() -> (tempfile::TempDir, DuxPaths) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        let paths = DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        (tmp, paths)
    }

    /// The pre-consume seam announces a reload the drainer has not applied yet, so
    /// it must not move the caps the routes answer on: an apply that fails would
    /// A command-line change the core's very first turn applies still hands
    /// its status to the terminal UI: a request that waited in the socket's
    /// backlog during a hand-over is exactly that, the new core's first work.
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

    /// leave every route running the incoming limits against the old config.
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

    /// THE STATUS CONTRACT, in concurrent mode.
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
            foregrounds_changed: false,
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
        svc.note_drained_maintenance(&dux_core::background_serve::DrainedMaintenance {
            pruned: Vec::new(),
            foregrounds_changed: false,
        });
        assert_eq!(
            svc.mutation_version, before,
            "a throttled or unchanged refresh must not reopen the gate every interval"
        );

        svc.note_drained_maintenance(&dux_core::background_serve::DrainedMaintenance {
            pruned: Vec::new(),
            foregrounds_changed: true,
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
        let err = launch_agent(&mut engine, &slot).expect_err("closing session must refuse");
        assert!(
            err.contains("being deleted"),
            "refusal message should be surfaced verbatim: {err}"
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
            Some(format!("tab-launch-{}", slot.as_str()).as_str()),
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

        let err = launch_agent(&mut engine, slot.as_str()).expect_err("the start is refused");
        assert!(err.contains(said), "{err}");
        assert!(!engine.is_in_flight(&dux_core::engine::InFlightKey::AgentLaunch(slot)));
    }

    /// An engine whose agent has ALREADY had its slot promoted: the claude tab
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

        let err = launch_agent(&mut engine, "t2").expect_err("closing session must refuse");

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
        assert_eq!(
            emitted.key.as_deref(),
            Some("tab-launch-t2"),
            "keyed on the promoted tab's own id"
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
        let (_tmp, paths) = temp_paths();
        let engine = engine_with_a_promoted_codex_slot(&paths);
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

        assert_eq!(
            handle.slot_tab_id("s1".to_string()).await.as_deref(),
            Some("t2")
        );
        assert!(handle.is_slot_tab("s1".to_string(), "t2").await);
        assert!(!handle.is_slot_tab("s1".to_string(), "s1").await);
        assert_eq!(
            handle.tab_session("t2".to_string()).await,
            None,
            "the promoted slot is not an extra tab any more"
        );
    }

    #[tokio::test]
    async fn apply_wire_toggle_reflects_in_spine_and_emits_sessions_change() {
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
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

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
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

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
        let (handle, join) = crate::test_support::spawn_test_engine(engine);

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
            for_terminal: None,
            generations: std::collections::HashMap::new(),
        }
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
        // LOW 5: a commit-msg clear must not dismiss a concurrent same-key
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

        let mut prev_streaming: std::collections::HashMap<String, bool> =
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
        let (_tmp, paths) = temp_paths();
        seed_session(&paths, "s1");
        let mut engine = bootstrap_engine(&paths).expect("bootstrap");
        // The agent is flagged for attention before anyone opens it.
        let slot = engine.sessions[0].slot_tab_id().to_string();
        engine.needs_attention.insert(TabId::new(slot.clone()));
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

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

    // ── Bug 1: "Save" persists but does not apply ────────────────────────────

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
            if handle.browse_start_dir().await.as_deref() == Some(want) {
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
        let (_tmp, paths) = temp_paths();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

        // Baseline: the live config resolves to dir A.
        assert_eq!(
            handle.browse_start_dir().await.as_deref(),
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
            handle.browse_start_dir().await.as_deref(),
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
            .expect_err("refused");
        assert!(refusal.contains("server.auth"), "{refusal}");
        assert!(refusal.contains("was not made"), "{refusal}");
        assert_eq!(std::fs::read_to_string(&paths.config_path).unwrap(), broken);
    }

    /// The web's "recover config" keeps the file's own `[server.auth]`: a
    /// password set on disk after this dux started is not replaced by the
    /// running config's (here, none).
    #[tokio::test]
    async fn recovering_the_config_keeps_the_files_server_auth() {
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"before.example.com\"]\n",
        )
        .expect("seed config");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nallowed_hosts = [\"before.example.com\"]\n",
        )
        .expect("seed config");
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        write_start_dir_config(&paths, dir_a.path());

        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);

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
        let owners = crate::pty_owners::PtySizeOwners::default();
        handle_request(
            engine,
            req,
            &mut status,
            &config_reload_tx,
            &mut disk_ahead,
            &owners,
        );
    }

    /// A `cat`-backed companion terminal on a bootstrapped engine, so a
    /// `WritePty` actually reaches a live PTY.
    fn engine_with_terminal() -> (tempfile::TempDir, Engine, String) {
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
                "CreatedSessionForOp",
                EngineRequest::CreatedSessionForOp("op1".into(), dead_reply()),
                false,
            ),
            (
                "NextChangesRev",
                EngineRequest::NextChangesRev("s1".into(), dead_reply()),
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
                    branch: dux_core::worktree_manager::BranchRemoval::Keep,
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

    #[test]
    fn spine_gate_covers_every_request_kind() {
        // A variant added to `EngineRequest` without a row above would leave this
        // count behind. The exhaustive `match` is what forces an ANSWER; this is
        // what forces the answer to be EXERCISED, so a new kind cannot be waved
        // through with a copied-from-its-neighbour `false` that nothing reads.
        assert_eq!(
            request_kind_answers().len(),
            59,
            "every EngineRequest kind needs a row in request_kind_answers; \
             update the count deliberately when adding one"
        );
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

        let worktree = tempfile::tempdir().expect("worktree");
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
    fn the_auto_reopen_log_line_counts_the_agents() {
        assert_eq!(
            auto_reopen_log_line(1),
            "Auto-reopening 1 agent that was running when dux last exited..."
        );
        assert_eq!(
            auto_reopen_log_line(3),
            "Auto-reopening 3 agents that were running when dux last exited..."
        );
    }

    /// `dux server` started with no config.toml, and the user then writes
    /// one by hand: a save from memory keeps what they wrote, changing only
    /// what memory changed.
    #[tokio::test]
    async fn a_config_written_by_hand_after_a_start_without_one_survives_a_save() {
        let (_tmp, paths) = temp_paths();
        let _ = std::fs::remove_file(&paths.config_path);
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let message = refused.expect_err("a file dux server refuses is not adopted");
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
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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

    /// The raw editor's guards judge the file as a start would load it, after
    /// the load migrations: a deprecated `[server] bind` that a start turns
    /// into `host = "0.0.0.0"` is the host changing, and is refused.
    #[tokio::test]
    async fn a_raw_save_cannot_change_the_host_through_a_deprecated_bind() {
        let (_tmp, paths) = temp_paths();
        std::fs::write(
            &paths.config_path,
            "[server]\nhost = \"127.0.0.1\"\nport = 3890\n",
        )
        .unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        std::fs::write(&paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
        let saved = handle
            .write_raw_config("[ui]\nleft_width_pct = 25\n".to_string(), None)
            .await;
        assert!(matches!(saved, Err(RawWriteError::Refused(_))), "{saved:?}");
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = crate::test_support::spawn_test_engine(engine);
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
        let (_tmp, paths) = temp_paths();
        let engine = bootstrap_engine(&paths).expect("bootstrap");
        let (handle, _join) = spawn_engine_thread_with_tick(engine, Duration::from_millis(2));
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
