//! Engine-side dispatch for `WorkerEvent`s: `Engine::process_worker_event`
//! performs the domain-state mutation and returns an `EventReaction` for the App
//! to apply. The engine never touches view state; each view-side effect is an
//! `EventReaction` variant that the App's `apply_reaction` translates.

use std::time::Instant;

use chrono::Utc;

use crate::config::Config;
use crate::engine::{CreateLaunchOutcome, Engine, InFlightKey, ResolvedFinal};
use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::logger;
use crate::model::{
    AgentSession, GhStatus, Project, ProjectBranchStatus, ProviderKind, SessionStatus,
};
use crate::poller_status::PollerNotice;
use crate::prose::ProseSegment;
use crate::startup::StartupCommandLogListing;
use crate::status_text::StatusText;
use crate::statusline::{QuietSurfaces, StatusScope, StatusTone};
use crate::worker::{
    AgentLaunchFailedData, AgentLaunchKind, AgentLaunchReadyData, BranchWarningKind, BrowserEntry,
    CreateAgentBranchInspection, NonDefaultBranchAction, ProjectPersistenceAction,
    ProjectWorktreeEntry, PullTarget, ResolvedPullRequest, ResourceStats, WorkerEvent,
};

/// Add `told` to a create's success line and to the notes its startup failure
/// keeps.
fn add_to_create_final(
    status_message: &mut StatusText,
    status_notes: &mut Option<Box<StatusText>>,
    told: StatusText,
) {
    *status_message = crate::status_text![std::mem::take(status_message), " ", told.clone()];
    *status_notes = Some(Box::new(match status_notes.take() {
        Some(notes) => crate::status_text![*notes, " ", told],
        None => told,
    }));
}

/// Log line for an intentional branch rename, written once the git rename
/// succeeded; `label` is the agent's display name.
pub(crate) fn branch_rename_log_line(
    session_id: &str,
    label: &str,
    new: &str,
    previous: &str,
    original: &str,
) -> String {
    format!(
        // quote-ok: a line for dux.log.
        "[{session_id}] agent \"{label}\" renamed branch to {new} from {previous} (original branch name was {original})"
    )
}

/// Log line for a branch change made outside dux, picked up by the branch-sync
/// poller and written at warning tone so the drift is greppable in `dux.log`.
pub(crate) fn branch_drift_log_line(
    session_id: &str,
    label: &str,
    new: &str,
    previous: &str,
    original: &str,
) -> String {
    format!(
        // quote-ok: a line for dux.log.
        "[{session_id}] agent \"{label}\" branch changed externally to {new} from {previous} \
         (original was {original}). If unexpected, check for git activity in the worktree outside dux"
    )
}

/// Status-line update returned from the Engine for the App to apply.
#[derive(Clone, Debug)]
pub struct StatusUpdate {
    /// How the message reads: busy, info, warning or error.
    pub tone: StatusTone,
    /// The plain sentence: what the terminal UI prints, byte for byte.
    pub message: String,
    /// The parts `message` was built from, so the web can draw names as chips;
    /// `None` for a finished string. The TUI never reads it.
    pub segments: Option<Vec<ProseSegment>>,
    /// The question this status puts to the user, when it is one: a prompt in
    /// the TUI, a dialog on the web. Other readers show `message`.
    pub ask: Option<crate::status_text::StatusAsk>,
    /// Correlation key: `None` for an unkeyed transient, `Some` for a keyed op
    /// whose final carries the same key and replaces the matching web toast.
    pub key: Option<String>,
    /// Delivery audience, defaulting to [`StatusScope::All`]. Stamped from
    /// `Engine::current_origin` so a web operation's toasts reach its connection.
    pub scope: StatusScope,
    /// Whether the surface must hold this message until the user dismisses it.
    /// See [`crate::statusline::KeyedWireStatus::sticky`]; the TUI ignores it.
    pub sticky: bool,
    /// Which surfaces withhold this message. See [`QuietSurfaces`]: a
    /// confirmation is owed wherever the screen cannot vouch for the outcome.
    pub quiet_on: QuietSurfaces,
    /// See [`StatusText::uncut`]; read by operation records, never shown.
    pub uncut: Option<Box<crate::prose::Prose>>,
}

impl StatusUpdate {
    /// Build a status from its tone, optional key and message, the shape every
    /// named constructor below shares.
    fn with_tone(tone: StatusTone, key: Option<String>, message: impl Into<StatusText>) -> Self {
        let message = message.into();
        let ask = message.ask().cloned();
        let uncut = message.uncut().cloned().map(Box::new);
        let (message, segments) = message.into_parts();
        Self {
            tone,
            message,
            segments,
            ask,
            key,
            scope: StatusScope::All,
            sticky: false,
            quiet_on: QuietSurfaces::LOUD,
            uncut,
        }
    }
    /// An info-toned status saying `message`.
    pub fn info(message: impl Into<StatusText>) -> Self {
        Self::with_tone(StatusTone::Info, None, message)
    }
    /// SEALED: a `Busy` status is born only from a [`StatusOp`], whose outcomes
    /// make it a `pub(crate)` constructor no surface crate can hand-roll.
    ///
    /// [`StatusOp`]: crate::engine::StatusOp
    pub(crate) fn busy(message: impl Into<StatusText>) -> Self {
        Self::with_tone(StatusTone::Busy, None, message)
    }
    /// A warning-toned status saying `message`.
    pub fn warning(message: impl Into<StatusText>) -> Self {
        Self::with_tone(StatusTone::Warning, None, message)
    }
    /// An error-toned status saying `message`.
    pub fn error(message: impl Into<StatusText>) -> Self {
        Self::with_tone(StatusTone::Error, None, message)
    }

    /// Construct a keyed status update in a FINAL tone; a busy comes only from a
    /// [`StatusOp`], which declares its outcomes and registers its key.
    ///
    /// [`StatusOp`]: crate::engine::StatusOp
    pub fn keyed(key: impl Into<String>, tone: StatusTone, message: impl Into<StatusText>) -> Self {
        debug_assert_ne!(
            tone,
            StatusTone::Busy,
            "a busy status comes from a StatusOp, never from StatusUpdate::keyed"
        );
        Self::with_tone(tone, Some(key.into()), message)
    }

    /// Mark this status as one that waits for the user (builder form): the user
    /// must act outside the toast to recover, or something may have been lost.
    #[must_use]
    pub fn sticky(mut self) -> Self {
        self.sticky = true;
        self
    }

    /// Attach a correlation key to this update (builder form). Lets callers
    /// start from one of the tone helpers and then chain `.with_key(k)`.
    #[must_use]
    pub fn with_key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Set this update's delivery [`StatusScope`] (builder form). Used by the
    /// engine mint sites to stamp `current_origin` onto a freshly-minted status.
    #[must_use]
    pub fn with_scope(mut self, scope: StatusScope) -> Self {
        self.scope = scope;
        self
    }

    /// Withhold this message from the named surfaces (builder form). The caller
    /// states both halves and says at the site why the quieted half needs none.
    #[must_use]
    pub fn quiet_on(mut self, quiet_on: QuietSurfaces) -> Self {
        self.quiet_on = quiet_on;
        self
    }
}

/// The one status key every "GitHub features came back / went away" message
/// carries, so the surfaces replace the standing one instead of stacking.
pub(crate) const GH_AVAILABILITY_STATUS_KEY: &str = "gh-availability";

/// What the App must do after the Engine processed a `WorkerEvent`: the Engine
/// owns every domain-state mutation, and any view-side effect is described here.
#[derive(Debug)]
pub enum EventReaction {
    /// Engine fully handled the event; no view follow-up needed.
    Nothing,
    /// Set the status line.
    Status(StatusUpdate),
    /// Dismiss a keyed status with no replacement message: the TUI removes the
    /// keyed entry and the web emits a `StatusCleared` frame for the key.
    ClearStatus(String),
    /// Questions about the programs in a worktree are settled: answered on
    /// some surface, the worktree is being removed, or its project left dux.
    /// Every surface closes them, unless it is the one waiting for its own
    /// answer to finish. A question asked after the settle stays open.
    StopProgramsSettled(crate::folder_programs::Settle),
    /// Perform multiple reactions in order.
    Multi(Vec<EventReaction>),

    // -- View-sync triggers (the App's derived cache lives in App state). --
    /// Rebuild the sidebar rows from the engine's state.
    RebuildLeftItems,
    /// Read the watched worktree's changed files again.
    ReloadChangedFiles,
    /// Clamp the changed-files cursor to the list it now points into.
    ClampFilesCursor,

    // -- Agent launch: the Engine mutates domain state and returns a typed,
    //    view-only outcome the App applies. --
    /// A provider launch came up; the engine has done its part.
    AgentLaunchReadyView(Box<AgentLaunchReadyOutcome>),
    /// A provider launch failed; the engine has done its part.
    AgentLaunchFailedView(Box<AgentLaunchFailedOutcome>),

    // -- Picker/browser prompts. --
    /// A folder browser listing arrived.
    BrowserEntriesArrived {
        /// The directory listed.
        dir: std::path::PathBuf,
        /// Its rows, or the sentence saying why it could not be listed.
        entries: Result<Vec<BrowserEntry>, String>,
    },
    /// A project's worktrees arrived for the adopt picker.
    ProjectWorktreesArrived {
        /// The project listed.
        project_id: String,
        /// The worktrees, or why they could not be listed.
        result: Result<Vec<ProjectWorktreeEntry>, String>,
        /// Correlation id for a TUI `HandlerStatusOp` whose final is resolved in
        /// the completion handler. `None` for the web/wire path.
        status_op_id: Option<String>,
    },

    /// The worktree manager's listing arrived (TUI only; the web reads the
    /// same core function through its REST route).
    ManageableWorktreesArrived {
        /// The project listed.
        project_id: String,
        /// The managed worktrees, or why they could not be listed.
        result: Result<Vec<crate::worktree_manager::ManagedWorktree>, String>,
        /// The left-over folders recorded for the project (empty when the
        /// worktrees could not be listed).
        leftovers: Vec<crate::leftover_folders::LeftoverFolder>,
        /// The worktrees the manager lists but never removes, the person's
        /// and those dux cannot tell who made.
        others: Vec<ProjectWorktreeEntry>,
        /// The op whose final the handler resolves, if any.
        status_op_id: Option<String>,
    },

    // -- PR / refs follow-ups. --
    /// A pull request resolved for a new agent: name the agent, or create it.
    OpenNewAgentPromptForPr {
        /// The pull request resolved.
        pr: Box<ResolvedPullRequest>,
        /// Correlation id for a web PR-lookup `HandlerStatusOp`, cleared once
        /// the create dispatch takes over; `None` for the TUI's name prompt.
        status_op_id: Option<String>,
    },

    // -- Worktree delete follow-up. --
    /// A deleted agent's worktree was removed.
    WorktreeRemoveSucceeded {
        /// The agent deleted.
        session_id: String,
        /// What happened to each branch.
        branches: RemovedBranches,
        /// The busy this delete put on the status line, so only that one is
        /// cleared.
        our_busy_message: Option<StatusText>,
    },
    /// A deleted agent's worktree could not be removed; its record is kept.
    WorktreeRemoveFailed {
        /// The agent being deleted.
        session_id: String,
        /// Why the removal failed.
        message: StatusText,
    },
    /// A deleted agent's worktree was kept, for a worktree inside it, a folder that is not the
    /// one dux made, or a folder that is not there; nothing failed.
    WorktreeRemoveKept {
        /// The agent deleted.
        session_id: String,
        /// Why the worktree stays, or, as `said` tells, what the removal did and left.
        reason: StatusText,
        /// How `reason` is worded.
        said: KeptSaid,
        /// What became of each branch the removal was asked to delete, when it left the
        /// worktree's path as it is and handled them itself; empty otherwise.
        branches: Vec<crate::branch_history::BranchOutcome>,
    },
    /// A deleted agent's worktree removal is waiting for operations still
    /// running in it; each surface re-emits its delete busy with `message`.
    WorktreeRemoveWaiting {
        /// The agent being deleted.
        session_id: String,
        /// What the removal is waiting for.
        message: StatusText,
    },

    // -- Deletion `Command` view follow-ups. --
    /// The engine half of a delete finished.
    FinishDeleteSessionView(Box<FinishDeleteSessionView>),
    /// A delete began, inline or with its worktree removal deferred.
    BeginDeleteSessionView(Box<BeginDeleteSessionView>),

    // -- Resource monitor. --
    /// Rows plus whether this sample had to re-establish its CPU baseline
    /// (see [`WorkerEvent::ResourceStatsReady`]).
    ResourceStatsArrived(Vec<ResourceStats>, bool),

    // -- Add-project / branch-checkout follow-ups (App helpers). --
    /// A checkout switched off a non-default branch: register the project.
    AddProjectAfterBranchCheckout {
        /// The folder to register.
        path: String,
        /// The project's display name.
        name: String,
        /// The branch the checkout was switched to.
        target_branch: String,
        /// The branch the project leads with.
        leading_branch: String,
        /// Correlation id for a web add-project `HandlerStatusOp`, resolved in
        /// `drive_add_project_followup`; `None` for the TUI.
        status_op_id: Option<String>,
    },
    /// A fresh repo's empty initial commit was created: register the project on
    /// its now-born branch. Like `AddProjectAfterBranchCheckout` with no switch.
    AddProjectAfterInitialCommit {
        /// The folder to register.
        path: String,
        /// The project's display name.
        name: String,
        /// The branch the commit landed on (the repo's real current branch).
        branch: String,
        /// The branch the project leads with.
        leading_branch: String,
        /// This add ran `git init` first (the adopt-a-folder flow).
        initialized_repo: bool,
        /// The worker seeded a starter `.gitignore`.
        seeded_gitignore: bool,
        /// Non-fatal seed failure to surface as a persistent warning.
        seed_warning: Option<String>,
        /// Correlation id for a web add-project `HandlerStatusOp`. `Some` on the
        /// web path, resolved in `drive_add_project_followup`; `None` for the TUI.
        status_op_id: Option<String>,
    },

    /// A clone is ready to become a project: add it and start its first
    /// agent, through [`Engine::finish_clone`], on exactly one surface.
    AddProjectAfterClone(Box<crate::clone_project::ClonedProject>),

    // -- Branch inspection follow-ups (App helpers). --
    /// A project checkout was read: open the New Agent prompt on it.
    ContinueCreateAgentAfterInspection {
        /// The project inspected.
        project: Project,
        /// What its checkout is on.
        inspection: CreateAgentBranchInspection,
    },
    /// A project checkout is off its default branch: switch it.
    DispatchProjectDefaultBranchCheckout {
        /// The project switched.
        project: Project,
        /// The branch to switch to.
        default_branch: String,
        /// Correlation id for a web checkout `HandlerStatusOp`, forwarded into
        /// worker 2 so the checkout's completion resolves it; `None` for the TUI.
        status_op_id: Option<String>,
    },

    // -- Config reload (App helpers). --
    /// A reloaded config is ready for the surface to apply.
    ApplyReloadedConfig(Box<Config>),
    /// A config reload failed; say why and offer recovery.
    OpenConfigReloadFailedModal(String),
    /// The engine adopted a reloaded config it could not fully apply: `before`
    /// is the config it replaced and `error` why the apply failed. The surface
    /// reports it with [`crate::config_reload_status::adopted_but_apply_failed`].
    ConfigAdopted {
        /// The config the reload replaced.
        before: Box<Config>,
        /// Whether the GitHub integration was on before the reload.
        github_was_enabled: bool,
        /// Why the apply failed.
        error: String,
    },

    // -- Project persistence (App applies view follow-up; Engine performed mutations). --
    /// A project change was saved; the engine has mirrored it in memory.
    ProjectPersistenceOutcome(Box<ProjectPersistenceOutcome>),

    // -- Startup command / log picker (App opens the overlay). --
    /// A scope's runs are loaded; open the picker on the newest one. Only
    /// emitted when the listing is NON-empty: an empty scope is reported by the
    /// load's keyed status and opens nothing.
    StartupLogsArrived {
        /// Whose startup command runs were listed.
        scope_label: crate::prose::Prose,
        /// The runs, newest first, with the newest one's contents.
        listing: StartupCommandLogListing,
    },
    /// A run the picker moved onto finished reading. The App applies it only if
    /// `path` is still the selected run.
    StartupLogContentArrived {
        /// The run file that was read.
        path: std::path::PathBuf,
        /// Its contents, or why it could not be read.
        result: Result<String, String>,
    },

    // -- Agent-creation dispatch. --
    /// View follow-up for `Command::DispatchAgentLaunch`: `launched` says whether
    /// a worker started, and `status` is set only on the already-in-flight path.
    DispatchAgentLaunchView(Box<DispatchAgentLaunchView>),

    // -- Companion terminal deletion. --
    /// View follow-up for `Command::DeleteTerminal`: the Engine has dropped the
    /// `PtyClient`, and the App clears `active_terminal_id` if it matches.
    DeleteTerminalView(Box<DeleteTerminalView>),

    // -- Web-server flip pre-flight: the App owns the listeners. --
    /// The worker that ran Tailscale detection and bound the local-mode listeners
    /// finished; the App stashes `pending_server_flip` or surfaces the error.
    ServerFlipPreflightReady {
        /// The bound listeners and their display URLs, or why binding failed.
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        /// A non-fatal note to show beside the result.
        warning: Option<String>,
        /// The pre-flight's warnings and Tailscale facts, for the flip's log.
        startup: crate::serve_log::StartupNotes,
    },
    /// The background web server's bind pre-flight finished, the same shape and
    /// pass-through as `ServerFlipPreflightReady`, but starting a serve beside a
    /// TUI rather than ending one.
    BackgroundServerPreflightReady {
        /// The bound listeners and their display URLs, or why binding failed.
        result: Result<(Vec<std::net::TcpListener>, Vec<String>), String>,
        /// A non-fatal note to show beside the result.
        warning: Option<String>,
        /// The pre-flight's warnings and Tailscale facts, for the serve's log.
        startup: crate::serve_log::StartupNotes,
    },
    /// The background web server finished applying a live `[server] tailscale`
    /// change. The terminal UI resolves its pending status op with it.
    TailscaleModeApplied {
        /// The mode asked for.
        mode: crate::config::TailscaleMode,
        /// What applying it did.
        outcome: crate::config::TailscaleModeOutcome,
    },
    /// Whether GitHub features work has changed, emitted only on the transition.
    /// A browser needs it because `gh_available` rides the bootstrap document it
    /// fetched once; a surface reading `Engine::gh_status` live needs nothing.
    GhAvailabilityChanged {
        /// Whether GitHub features work now.
        available: bool,
    },
    /// The GitHub facts a browser holds in its bootstrap document moved without
    /// an availability transition, so the browser refetches it; the terminal UI
    /// reads those facts live.
    GithubFactsChanged,
    /// A setting a browser holds in its bootstrap document changed on the
    /// terminal UI, outside a reload; the browser refetches the document.
    SettingsChanged,
}

impl EventReaction {
    /// `reactions` as one: none is [`Self::Nothing`], one is itself, more are [`Self::Multi`].
    pub(crate) fn of_all(mut reactions: Vec<EventReaction>) -> Self {
        match reactions.len() {
            0 => Self::Nothing,
            1 => reactions.remove(0),
            _ => Self::Multi(reactions),
        }
    }
}

/// The agent `Engine::detach_conflicting_worktree_session` detached, for the caller's status.
#[derive(Clone, Debug)]
pub struct DetachedSession {
    pub(crate) id: String,
    /// The detached agent's label, for the status.
    pub label: String,
}

/// View-only follow-up for `WorkerEvent::AgentLaunchReady`. The Engine has done
/// every domain-state mutation; the App applies `last_pty_size`, clears the
/// detached agent's `pty_activity`, rebuilds views, and sets status.
#[derive(Debug)]
pub struct AgentLaunchReadyOutcome {
    /// The agent the launched tab belongs to.
    pub session: AgentSession,
    /// The tab whose launch completed (the slot tab id for the session-slot tab). Lets a
    /// surface route an extra-tab ready to the correct pane without re-deriving.
    pub tab_id: String,
    /// The terminal size the provider was spawned at, as rows and columns.
    pub pty_size: (u16, u16),
    /// The agent detached because it held the same worktree's live PTY, if any.
    pub detached_session_id: Option<String>,
    /// Copied from `AgentLaunchRequest::wants_fullscreen`: the TUI lands the
    /// completion fullscreen when `true`, focused-but-minimized otherwise.
    pub wants_fullscreen: bool,
    /// Copied from `AgentLaunchRequest::status_quiet`: which surfaces withhold
    /// this launch's completion message. Each surface honours its own half.
    pub status_quiet: QuietSurfaces,
    /// What the surface does with the launch.
    pub view: AgentLaunchReadyView,
}

/// What a surface does once a provider launch came up.
#[derive(Debug)]
pub enum AgentLaunchReadyView {
    /// Create-kind launch: `session_store.upsert_session` failed before the
    /// session could be committed. App surfaces the error; no view rebuild.
    CreatePersistFailed {
        /// The store's error.
        error: String,
    },
    /// Create-kind launch committed: the App rebuilds left items, selects the new
    /// session, reloads changed files, and shows the startup error or status.
    CreateCommitted {
        /// The create's success line.
        status_message: crate::status_text::StatusText,
        /// The startup command's error, when it failed.
        startup_result_error: Option<StatusText>,
    },
    /// Non-Create launch found the session vanished. App does nothing
    /// (Engine has already logged the "dropping launched PTY" line).
    SessionMissing,
    /// Reconnect / `ForceReconnect`: App shows the agent surface + sets info.
    Reconnect {
        /// The line the relaunch reports.
        status_message: crate::status_text::StatusText,
    },
    /// `ResumeFallback`: App shows the agent surface only if `session_id` is
    /// the currently selected session, and always sets info.
    ResumeFallback {
        /// The agent relaunched.
        session_id: String,
        /// The line the relaunch reports.
        status_message: crate::status_text::StatusText,
    },
    /// `StartupAutoReopen`: App does nothing.
    StartupAutoReopen,
}

/// View-only follow-up for `WorkerEvent::AgentLaunchFailed`; the Engine has
/// cleared the launch locks, logged the fallback cases, and marked
/// `ResumeFallback` sessions Detached. The App only formats the status message.
#[derive(Debug)]
pub enum AgentLaunchFailedOutcome {
    /// A create's first launch failed.
    Create {
        /// The project the failed create belonged to, or `None` for a standalone
        /// agent, which belongs to no project.
        project_id: Option<String>,
        /// Why the launch failed.
        message: StatusText,
    },
    /// Reconnect-family failure. `session_id` is the session being relaunched,
    /// used to key the failure status over its "launching…" busy toast.
    Reconnect {
        /// The agent whose launch failed.
        session_id: String,
        /// The agent's display label, not a branch: its title, else the branch it
        /// tracks, else a standalone agent's folder name.
        agent_label: String,
        /// Why the launch failed.
        message: StatusText,
    },
    /// Force-reconnect failure. `session_id` carries the pre-existing session
    /// id for the same keying purpose as `Reconnect`.
    ForceReconnect {
        /// The agent whose launch failed.
        session_id: String,
        /// The agent's display label, not a branch: its title, else the branch it
        /// tracks, else a standalone agent's folder name.
        agent_label: String,
        /// Why the launch failed.
        message: StatusText,
    },
    /// Engine logged + marked Detached; App has nothing to do.
    ResumeFallback,
    /// Startup-auto-reopen failure. `session_id` carries the pre-existing
    /// session id for the same keying purpose as `Reconnect`.
    StartupAutoReopen {
        /// The agent whose launch failed.
        session_id: String,
        /// The agent's display label, not a branch: its title, else the branch it
        /// tracks, else a standalone agent's folder name.
        agent_label: String,
        /// Why the launch failed.
        message: StatusText,
    },
    /// A tab launch failed. `tab_id` keys the failure toast to the tab; a fresh
    /// tab that never came up has its row deleted, while a relaunch keeps it.
    Tab {
        /// The agent the tab belongs to.
        session_id: String,
        /// The tab whose launch failed.
        tab_id: String,
        /// The agent's display label, not a branch: its title, else the branch it
        /// tracks, else a standalone agent's folder name.
        agent_label: String,
        /// Why the launch failed.
        message: StatusText,
    },
    /// A launch failure for an extra tab whose row was deleted while the launch
    /// was in flight: silent, because the tab is already closed to the user.
    Silent,
}

/// Domain mutations the Engine performed for a `ProjectPersistenceCompleted`
/// event, carrying everything a surface needs for its view follow-up.
#[derive(Debug)]
pub struct ProjectPersistenceOutcome {
    /// The change that was saved, or failed to be.
    pub action: ProjectPersistenceAction,
    /// What the surface reports.
    pub view: ProjectPersistenceView,
    /// Correlation id for a TUI `HandlerStatusOp` or a web project-settings save
    /// that waits on this completion; `None` for engine internals.
    pub status_op_id: Option<String>,
}

/// What a surface reports once a project change was saved, or failed to be.
#[derive(Debug)]
pub enum ProjectPersistenceView {
    /// The save failed.
    PersistenceFailed {
        /// Why it failed.
        error: String,
    },
    /// A project was registered.
    Added {
        /// The project registered.
        project_id: String,
        /// The line to report.
        status_message: crate::status_text::StatusText,
    },
    /// A project was forgotten, its worktrees kept.
    Removed {
        /// Its display name.
        project_name: String,
    },
    /// A project and its worktrees were deleted.
    Deleted {
        /// Its display name.
        project_name: String,
    },
    /// A project's default provider changed.
    DefaultProviderUpdated {
        /// Its display name.
        project_name: String,
        /// The provider it now defaults to, or `None` to follow the global
        /// default.
        provider: Option<ProviderKind>,
        /// The global default, named when the project follows it.
        global_default: ProviderKind,
    },
    /// Whether a project's agents reopen at startup changed.
    AutoReopenUpdated {
        /// Its display name.
        project_name: String,
        /// The project's choice, or `None` to follow the global setting.
        auto_reopen_agents: Option<bool>,
    },
    /// A project's startup command changed.
    StartupCommandUpdated {
        /// Its display name.
        project_name: String,
        /// The command new agents run, or `None` for none.
        startup_command: Option<String>,
    },
    /// A project's environment variables changed.
    EnvUpdated {
        /// Its display name.
        project_name: String,
        /// Each variable the save changed, by name: its new value, or `None`
        /// for removed. The project may set others it did not name.
        changes: std::collections::BTreeMap<String, Option<String>>,
    },
}

/// What happened to the agent's branches when its worktree was removed. Two
/// shapes, because a delete either removes the branches dux made or keeps the
/// ones that are not its own, and only the first has git's report to give.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RemovedBranches {
    /// dux deleted the branches it owned; git's per-branch report.
    Deleted(crate::git::RemoveResult),
    /// Nothing was deleted: the worktree went and the branches stayed, for the
    /// reason in [`crate::model::BranchKeptReason`].
    Kept(crate::model::BranchKeptReason),
    /// An agent delete's account of every branch its worktree was on, each
    /// deleted at the commit shown to the user or kept with why.
    Outcomes(Vec<crate::branch_history::BranchOutcome>),
}

impl RemovedBranches {
    /// Whether git refused a branch, which leaves it for the user to remove.
    pub fn refused_a_branch(&self) -> bool {
        match self {
            Self::Deleted(result) => result.refused_a_branch(),
            Self::Kept(_) => false,
            Self::Outcomes(outcomes) => outcomes.iter().any(|outcome| {
                matches!(
                    outcome.fate,
                    crate::branch_history::BranchFate::Refused { .. }
                )
            }),
        }
    }
}

/// What a delete dialog needs in order to ask git about the branch it offers to
/// remove. Only a managed agent has one: a standalone agent has no branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchDeleteInputs {
    /// The repository to run git in. The agent's project may be gone (an
    /// orphaned session), in which case there is no repository to ask.
    pub project_path: String,
    /// The branch the agent is on now.
    pub branch_name: String,
    /// The branch the agent was born on, empty when it was never recorded.
    pub initial_branch: String,
    pub(crate) branch_provenance: crate::model::BranchProvenance,
    /// The agent's worktree, whose HEAD reflog the offer reads again.
    pub(crate) worktree_path: String,
    /// When the agent was created.
    pub(crate) created_at: chrono::DateTime<Utc>,
    /// Every branch recorded for the agent.
    pub(crate) history: Vec<crate::branch_history::BranchHistoryEntry>,
    /// The project's own branches, never offered.
    pub(crate) protected: Vec<String>,
    /// The agent's id, for the branches the offer finds to be recorded.
    pub session_id: String,
    /// What git must find at the worktree before the offer reads it; `None`
    /// asks nothing, for a test.
    pub(crate) check: Option<crate::engine::FolderCheck>,
    /// Whether the records say the worktree dux made at `worktree_path` is gone, so whatever
    /// is there now is read for nothing the offer names.
    pub(crate) worktree_gone: bool,
}

#[cfg(test)]
impl BranchDeleteInputs {
    /// The branches the older single "also delete the branch" answer removes: the
    /// current branch and, when the agent moved off it, its birth branch.
    pub(crate) fn warned_branches(&self) -> Vec<&str> {
        let mut branches = vec![self.branch_name.as_str()];
        if !self.initial_branch.is_empty() && self.initial_branch != self.branch_name {
            branches.push(self.initial_branch.as_str());
        }
        branches
    }
}

/// The warning for a branch move the branch check saw but could not save.
fn unsaved_branch_drift(
    session_id: &str,
    label: &str,
    actual_branch: &str,
    err: &anyhow::Error,
) -> StatusUpdate {
    StatusUpdate::warning(crate::status_text![
        "The branch of agent ",
        q(label),
        " changed to ",
        q(actual_branch),
        format!(
            " outside dux, but dux could not save it: {err:#}. dux saves it the next time it \
             checks the agent's branch, once its database can be written again; until then the \
             agent shows its old branch. Check that the disk has room, and see dux.log."
        )
    ])
    .with_key(format!("branch-drift-save:{session_id}"))
}

/// What a removal takes from the worktree registry: its claim on the path, how
/// long it may wait, and where to say it is waiting.
pub(crate) struct RemovalCoordinationInputs<'a> {
    pub(crate) claim: crate::worktree_ops::RemovalClaim,
    pub(crate) wait: std::time::Duration,
    pub(crate) waiting_tx: Option<&'a std::sync::mpsc::Sender<crate::worker::WorkerEvent>>,
    /// The process registry, for the last look before git runs: a session
    /// started in the folder that this removal did not already end.
    pub(crate) registry: crate::process_sessions::AgentProcessRegistry,
    /// The live registry of this run, which the last look reads too; it differs
    /// from `registry` only for a removal resumed at a start.
    pub(crate) live: crate::process_sessions::AgentProcessRegistry,
    /// The session database, for the last look's occupancy question over the
    /// agents and projects as they are now.
    pub(crate) db_path: std::path::PathBuf,
}

/// A deferred worktree removal: end the agent's processes, wait for operations
/// in the worktree, then let git remove it and its branches. Blocking; a panic
/// becomes an `Err`, and a leading claim is finished on every exit. Test builds only.
#[cfg(test)]
pub(crate) fn perform_deferred_removal(
    session_id: &str,
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    branches: &crate::branch_history::BranchPlan,
    processes: &crate::engine::RemovalProcesses,
    coordination: RemovalCoordinationInputs<'_>,
) -> Result<RemovedBranches, StatusText> {
    perform_deferred_removal_in(
        session_id,
        project_path,
        managed,
        branches,
        processes,
        coordination,
        RemovalPlace::Worktree,
    )
    .map_err(|reason| StatusText::from(reason.into_prose()))
}

/// Wait on another removal already running for the same worktree.
fn join_existing_removal(
    join: crate::worktree_ops::RemovalJoin,
    wait: std::time::Duration,
    place: RemovalPlace,
) -> Result<RemovedBranches, KeptReason> {
    let path = join.path().to_path_buf();
    match join.wait(wait.saturating_mul(2) + std::time::Duration::from_secs(60)) {
        Some(Ok(branches)) => Ok(branches),
        Some(Err(status)) => Err(KeptReason::NeedsInstruction(
            status
                .prose()
                .cloned()
                .unwrap_or_else(|| crate::prose::Prose::from(status.message())),
        )),
        None => Err(match place {
            RemovalPlace::Worktree => KeptReason::AlreadyInstructs(
                crate::prose::Prose::new()
                    .text("another removal of the worktree at ")
                    .name(crate::home_path::shorten_home(&path))
                    .text(" is still running; check the worktree manager once it finishes"),
            ),
            RemovalPlace::CreatedFolder => KeptReason::NeedsInstruction(crate::prose::Prose::from(
                "another removal of it is still running",
            )),
        }),
    }
}

fn classify_removal_error(place: RemovalPlace, err: &anyhow::Error) -> KeptReason {
    // A mounted filesystem is not something the user can wait out: the sentence
    // already tells them to unmount it and try again.
    if let Some(mounted) = err.downcast_ref::<crate::git::WorktreeMounted>() {
        return KeptReason::AlreadyInstructs(mounted.prose());
    }
    match (
        place,
        err.downcast_ref::<crate::git::LeftoverWorktreeFolder>(),
    ) {
        (RemovalPlace::CreatedFolder, Some(leftover)) => {
            KeptReason::AlreadyInstructs(leftover_reason_without_path(leftover))
        }
        _ => KeptReason::NeedsInstruction(crate::prose::Prose::from(format!("{err:#}").as_str())),
    }
}

/// [`perform_deferred_removal`], worded for `place`.
pub(crate) fn perform_deferred_removal_in(
    session_id: &str,
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    branches: &crate::branch_history::BranchPlan,
    processes: &crate::engine::RemovalProcesses,
    coordination: RemovalCoordinationInputs<'_>,
    place: RemovalPlace,
) -> Result<RemovedBranches, KeptReason> {
    use std::panic::AssertUnwindSafe;
    let RemovalCoordinationInputs {
        claim,
        wait,
        waiting_tx,
        registry,
        live,
        db_path,
    } = coordination;
    // Held outside the unwind boundary, so even a panic below finishes it.
    let mut lease = None;
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let processes = &with_late_sessions(processes, &[&registry, &live], &managed.worktree_path);
        if let Some(reason) = kept_before_anything_ends(
            &registry,
            &live,
            managed,
            project_path,
            processes,
            place,
            &claim,
        )
        .or_else(|| not_the_one_made_before_ending(&db_path, managed))
        {
            if let crate::worktree_ops::RemovalClaim::Lead(leading) = claim {
                lease = Some(leading);
            }
            return Err(reason);
        }
        // git deletes everything under the worktree, so a mount at or inside it
        // is found before anything there is ended.
        let processes_ended =
            end_agent_processes_before_removal(processes, &registry, &managed.worktree_path)
                .map_err(|err| classify_removal_error(place, &err));
        let leading = match claim {
            crate::worktree_ops::RemovalClaim::Lead(leading) => lease.insert(leading),
            crate::worktree_ops::RemovalClaim::Join(join) => {
                processes_ended?;
                return join_existing_removal(join, wait, place);
            }
        };
        processes_ended?;
        let leading: &crate::worktree_ops::RemovalLease = leading;
        let last_look = |leading| {
            kept_at_the_last_look(project_path, managed, branches, leading, place, &db_path)
        };
        let look = || {
            wait_then_last_look_in(
                leading,
                &managed.worktree_path,
                wait,
                say_waiting(waiting_tx, session_id),
                &[&registry, &live],
                place,
                || {
                    occupant_after_wait(
                        leading,
                        &registry,
                        &live,
                        processes,
                        Some((&db_path, Some(session_id))),
                    )
                    .or_else(|| last_look(leading))
                },
            )
        };
        remove_after_last_look_with(
            look,
            || {
                remove_by_current_names(project_path, managed, leading, branches).map_err(|err| {
                    crate::leftover_folders::record_if_leftover(
                        &db_path,
                        std::path::Path::new(project_path),
                        &managed.project_id,
                        Some(managed.branch_provenance),
                        err,
                    )
                })
            },
            |err| classify_removal_error(place, &err),
        )
    }))
    .unwrap_or_else(|payload| {
        let reason = crate::engine::spawn_worker::format_panic_payload(&*payload);
        crate::logger::error(&format!(
            "deferred worktree-remove worker panicked for session {session_id}: {reason}"
        ));
        Err(KeptReason::NeedsInstruction(crate::prose::Prose::from(
            format!("Worker panicked: {reason}").as_str(),
        )))
    });
    if let Some(lease) = lease {
        lease.finish(
            result
                .clone()
                .map_err(|reason| StatusText::from(reason.into_prose())),
        );
    }
    result
}

/// What tells the engine, through `tx` when there is one, that the removal for agent
/// `session_id` waits for the operations it is given.
fn say_waiting<'a>(
    tx: Option<&'a std::sync::mpsc::Sender<crate::worker::WorkerEvent>>,
    session_id: &'a str,
) -> impl FnOnce(&[crate::worktree_ops::WorktreeOpKind]) + 'a {
    move |holders| {
        if let Some(tx) = tx {
            let _ = tx.send(crate::worker::WorkerEvent::WorktreeRemoveWaiting {
                session_id: session_id.to_string(),
                waiting_for: crate::worktree_ops::describe_holders(holders),
            });
        }
    }
}

/// Why a removal's last look keeps `managed`'s worktree, as nothing in it does: a worktree is
/// inside it, it is not the one dux made, or its folder is gone, when `branches`, under the
/// names a rename `leading` saw gave them, are handled as [`not_the_one_made`] says. Blocking.
fn kept_at_the_last_look(
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    branches: &crate::branch_history::BranchPlan,
    leading: &crate::worktree_ops::RemovalLease,
    place: RemovalPlace,
    db_path: &std::path::Path,
) -> Option<KeptReason> {
    let plan = branches.renamed(|name| leading.renamed(name));
    super::removal::managed_worktree_inside_keeps(project_path, managed, place)
        .or_else(|| not_the_one_made(db_path, project_path, managed, &plan, place))
}

/// Why a removal keeps `managed`'s worktree, in the repository at `project_path`, as the
/// session database at `db_path` records it: it is not the one dux made, or dux cannot tell
/// it is, and its branch stays with it; or nothing is at its path, so git's registration of it
/// stays and only the branches of `plan` git shows dux created for the agent go, which this
/// deletes. `None` while it is dux's to remove. Blocking: it runs git.
fn not_the_one_made(
    db_path: &std::path::Path,
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    plan: &crate::branch_history::BranchPlan,
    place: RemovalPlace,
) -> Option<KeptReason> {
    let worktree = std::path::Path::new(&managed.worktree_path);
    match crate::worktree_manager::worktree_to_remove(db_path, worktree) {
        crate::worktree_manager::WorktreeToRemove::Duxs => None,
        crate::worktree_manager::WorktreeToRemove::Kept(why) => {
            Some(KeptReason::NotTheOneMade(why))
        }
        crate::worktree_manager::WorktreeToRemove::FolderGone => Some(left_in_place(
            project_path,
            worktree,
            plan,
            place,
            LeftBecause::FolderGone,
        )),
        crate::worktree_manager::WorktreeToRemove::Replaced => Some(left_in_place(
            project_path,
            worktree,
            plan,
            place,
            LeftBecause::Replaced,
        )),
    }
}

/// Why a removal keeps `managed`'s worktree before it ends anything: it is not the one dux
/// made, or dux cannot tell it is, as the session database at `db_path` records it. A folder
/// that is not there, or one other than the one dux made, is left to the last look, which
/// handles its branches after whatever holds the path, such as a recreate, has let go.
/// Blocking: it reads the folder at the path.
fn not_the_one_made_before_ending(
    db_path: &std::path::Path,
    managed: &crate::model::ManagedWorkspace,
) -> Option<KeptReason> {
    let worktree = std::path::Path::new(&managed.worktree_path);
    match crate::worktree_manager::worktree_to_remove(db_path, worktree) {
        crate::worktree_manager::WorktreeToRemove::Kept(why) => {
            Some(KeptReason::NotTheOneMade(why))
        }
        crate::worktree_manager::WorktreeToRemove::Duxs
        | crate::worktree_manager::WorktreeToRemove::Replaced
        | crate::worktree_manager::WorktreeToRemove::FolderGone => None,
    }
}

/// Why a removal leaves a worktree's path as it is, handling the agent's branches itself.
#[derive(Clone, Copy)]
enum LeftBecause {
    /// Nothing is at the path.
    FolderGone,
    /// A folder other than the one dux made is at the path.
    Replaced,
}

/// What a removal of the worktree at `worktree`, in the repository at `project_path`, that
/// leaves its path as it is for `because`, does with `plan`'s branches and says, worded for
/// `place`: git's registration of whatever worktree is there stays, and only a branch git
/// shows dux created for the agent that no registered worktree has checked out goes.
/// Blocking: it runs git.
fn left_in_place(
    project_path: &str,
    worktree: &std::path::Path,
    plan: &crate::branch_history::BranchPlan,
    place: RemovalPlace,
    because: LeftBecause,
) -> KeptReason {
    let unregister = match place {
        RemovalPlace::Worktree => crate::worktree_manager::UnregisterFrom::Manager,
        RemovalPlace::CreatedFolder => crate::worktree_manager::UnregisterFrom::Git,
    };
    match crate::branch_history::remove_branches_with_folder_gone(
        std::path::Path::new(project_path),
        worktree,
        plan,
    ) {
        Ok(gone) => match because {
            LeftBecause::FolderGone => KeptReason::FolderGone {
                prose: crate::worktree_manager::folder_gone_prose(worktree, &gone, unregister),
                worktree: worktree.to_path_buf(),
                registration: gone.registration,
                branches: gone.branches,
            },
            LeftBecause::Replaced => KeptReason::Replaced {
                prose: crate::worktree_manager::replaced_prose(worktree, &gone, unregister),
                worktree: worktree.to_path_buf(),
                registration: gone.registration,
                branches: gone.branches,
            },
        },
        Err(err) => {
            logger::warn(&format!(
                "could not list the worktrees of {project_path} for the removal of {}, whose \
                 folder dux left as it is: {err:#}",
                worktree.display()
            ));
            let left = match because {
                LeftBecause::FolderGone => "its folder is not there",
                LeftBecause::Replaced => {
                    "dux cannot confirm the folder there is the one it made, so it left the folder"
                }
            };
            let prose = crate::prose::Prose::new()
                .text(format!(
                    "{left}, and git could not list the repository's worktrees, so dux left \
                     git's registration of it and its branches as they are; "
                ))
                .name("dux.log")
                .text(" says why");
            match because {
                LeftBecause::FolderGone => KeptReason::FolderGone {
                    prose,
                    worktree: worktree.to_path_buf(),
                    registration: crate::storage::Registration::Unknown,
                    branches: Vec::new(),
                },
                LeftBecause::Replaced => KeptReason::NotTheOneMade(prose),
            }
        }
    }
}

/// `processes` with every session registered in `folder` by now, after waiting
/// up to [`crate::process_sessions::SPAWN_WAIT`] for the spawns there to register
/// (one still unregistered is left to the last look). A deleted agent's startup
/// command spawned before the delete registers its session after `processes`
/// was taken, and every session started in the folder is the removal's to end.
/// Blocking.
fn with_late_sessions(
    processes: &crate::engine::RemovalProcesses,
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    folder: &str,
) -> crate::engine::RemovalProcesses {
    let folder = std::path::Path::new(folder);
    let mut processes = processes.clone();
    for registry in registries {
        let _ = registry.wait_for_spawns(folder, crate::process_sessions::SPAWN_WAIT);
        processes.sessions.extend(registry.sessions_in(folder));
    }
    processes.sessions.sort_by_key(|session| session.sid);
    processes.sessions.dedup();
    processes
}

/// The reason a removal keeps the folder before it ends any process: the folder or
/// its project does not answer, a worktree is inside it, or something dux never
/// ends runs in it. Blocking.
fn kept_before_anything_ends(
    registry: &crate::process_sessions::AgentProcessRegistry,
    live: &crate::process_sessions::AgentProcessRegistry,
    managed: &crate::model::ManagedWorkspace,
    project_path: &str,
    processes: &crate::engine::RemovalProcesses,
    place: RemovalPlace,
    claim: &crate::worktree_ops::RemovalClaim,
) -> Option<KeptReason> {
    let folder = &managed.worktree_path;
    // A worktree inside whose own removal dux runs is waited for, not a reason.
    let going = |inner: &std::path::Path| match claim {
        crate::worktree_ops::RemovalClaim::Lead(leading) => {
            leading.ops().removal_announced_at(inner)
        }
        crate::worktree_ops::RemovalClaim::Join(_) => false,
    };
    removal_folders_silent(&[registry, live], folder, project_path, place)
        // Asked again in the last look, for one made while the removal waited.
        .or_else(|| {
            super::removal::managed_worktree_inside_keeps_before_ending(
                project_path,
                managed,
                place,
                &going,
            )
        })
        // A standalone agent's processes are never ended.
        .or_else(|| {
            standalone_processes_keep_in(registry, folder, place).map(KeptReason::AlreadyInstructs)
        })
        // Nor is a shell dux started (a project or standalone terminal).
        .or_else(|| {
            #[cfg(test)]
            first_look_hooks::hold(live, std::path::Path::new(folder));
            cwd_keeps_reason(live, folder, processes, place)
        })
}

/// Look again at `folders` and at every folder the programs of `registries` were
/// started in, so a removal compares them by what these looks learned; the folders
/// among them that did not answer. Blocking.
pub(crate) fn look_again_at_folders(
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    folders: &[&std::path::Path],
) -> Vec<std::path::PathBuf> {
    let started_in: Vec<std::path::PathBuf> = registries
        .iter()
        .flat_map(|registry| registry.folders())
        .collect();
    crate::folder_wait::unanswered_among(
        folders
            .iter()
            .copied()
            .chain(started_in.iter().map(std::path::PathBuf::as_path)),
    )
}

/// Look again at every folder the checks of a removal compare; the reason to keep
/// `worktree` when it or its project does not answer. Blocking.
fn removal_folders_silent(
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    worktree: &str,
    project: &str,
    place: RemovalPlace,
) -> Option<KeptReason> {
    let (worktree, project) = (
        std::path::Path::new(worktree),
        std::path::Path::new(project),
    );
    let silent = look_again_at_folders(registries, &[worktree, project]);
    let reason = if silent.iter().any(|folder| folder == worktree) {
        crate::prose::Prose::from("it did not answer")
    } else if silent.iter().any(|folder| folder == project) {
        crate::prose::Prose::new()
            .text("the folder ")
            .name(crate::home_path::shorten_home(project))
            .text(" of its project did not answer")
    } else {
        return None;
    };
    let reason = reason.text("; check that the drive or network share it is on is connected");
    Some(match place {
        RemovalPlace::Worktree => KeptReason::AlreadyInstructs(
            crate::prose::Prose::new()
                .text("the worktree at ")
                .name(crate::home_path::shorten_home(worktree))
                .text(" was kept: ")
                .then(reason)
                .text(", then remove it from the worktree manager if you still want it gone."),
        ),
        RemovalPlace::CreatedFolder => KeptReason::NeedsInstruction(reason),
    })
}

/// What `work`, a removal, answers, or that its worktree or project went silent
/// meanwhile: it then goes on once the folder answers, and says how it ended
/// through `tx`, under `key` when one final it replaces is known.
pub(crate) fn removal_unless_silent(
    managed: &crate::model::ManagedWorkspace,
    project_path: &str,
    tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
    key: Option<String>,
    work: impl FnOnce() -> Result<RemovedBranches, KeptReason> + Send + 'static,
) -> Result<RemovedBranches, KeptReason> {
    let worktree = std::path::PathBuf::from(&managed.worktree_path);
    let asked_for = worktree.clone();
    let late_shown = crate::home_path::shorten_home(&worktree);
    let late_worktree = worktree.clone();
    let late = move |outcome: Result<Result<RemovedBranches, KeptReason>, _>| {
        let status = match outcome {
            Err(crate::folder_wait::Panicked) => {
                StatusUpdate::warning(crate::folder_wait::panicked_after_giving_up(
                    crate::folder_wait::Doing::Deleting,
                    &late_worktree,
                ))
            }
            Ok(Ok(_)) => StatusUpdate::info(
                crate::prose::Prose::new()
                    .text("Finished removing the worktree at ")
                    .name(late_shown)
                    .text(", whose folder answers again."),
            ),
            Ok(Err(reason)) => StatusUpdate::warning(reason.into_prose()),
        };
        crate::folder_wait::say_how_it_ended(&tx, key, status);
    };
    crate::folder_wait::unless_silent(
        &[worktree, std::path::PathBuf::from(project_path)],
        work,
        late,
    )
    .unwrap_or_else(|why| {
        Err(KeptReason::AlreadyInstructs(crate::folder_wait::gave_up(
            crate::folder_wait::Doing::Deleting,
            &asked_for,
            &why,
        )))
    })
}

/// What a deferred removal reports: programs in a worktree are the question
/// whether to stop them and delete it, or keep it; a created folder's reason
/// rides along for the folder removal's own final.
fn deferred_removal_result(
    outcome: Result<RemovedBranches, KeptReason>,
    place: RemovalPlace,
    managed: &crate::model::ManagedWorkspace,
    branches: &crate::branch_history::BranchPlan,
) -> (Result<RemovedBranches, StatusText>, Option<KeptReason>) {
    match outcome {
        Ok(branches) => (Ok(branches), None),
        Err(KeptReason::Programs(kept)) if place == RemovalPlace::Worktree => (
            Err(crate::folder_programs::question(
                crate::folder_programs::StopProgramsTarget {
                    asked: crate::folder_programs::QuestionId::next(),
                    project_id: managed.project_id.clone(),
                    folder: managed.worktree_path.clone(),
                    delete_branch: !branches.delete.is_empty(),
                    maker_unknown: false,
                    programs: kept.programs.iter().map(Into::into).collect(),
                },
            )),
            None,
        ),
        // Kept for a worktree inside it, which every surface reports as kept.
        Err(reason) if reason.keeps_without_failing() => {
            (Err(StatusText::from(reason.prose().clone())), Some(reason))
        }
        Err(reason) => (
            Err(StatusText::from(reason.prose().clone())),
            (place == RemovalPlace::CreatedFolder).then_some(reason),
        ),
    }
}

/// Reason-only prose for a worktree folder git unregistered but could not empty,
/// without repeating the folder's path or pointing at a deleted project's manager.
fn leftover_reason_without_path(
    leftover: &crate::git::LeftoverWorktreeFolder,
) -> crate::prose::Prose {
    let mut prose = crate::prose::Prose::new().text("something kept writing into it");
    crate::git::push_leftover_file_names(&mut prose, &leftover.leftovers, leftover.more);
    prose.push_text("; stop it, then delete the folder yourself");
    prose
}

/// Let git remove the worktree and do what the plan says with the branches,
/// addressing each branch by the name a rename gave it while the removal waited.
fn remove_by_current_names(
    project_path: &str,
    managed: &crate::model::ManagedWorkspace,
    leading: &crate::worktree_ops::RemovalLease,
    branches: &crate::branch_history::BranchPlan,
) -> anyhow::Result<RemovedBranches> {
    let plan = branches.renamed(|name| leading.renamed(name));
    crate::branch_history::remove_worktree_with_plan(
        std::path::Path::new(project_path),
        std::path::Path::new(&managed.worktree_path),
        &plan,
        managed.branch_provenance,
    )
    .map(RemovedBranches::Outcomes)
}

/// What a removal deletes, which decides how it words a folder it keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemovalPlace {
    /// A managed worktree: a kept one is named in a whole sentence that ends
    /// by pointing at the worktree manager.
    Worktree,
    /// A folder dux created for a deleted standalone agent: only the reason,
    /// which the folder removal's final sets in a sentence naming the folder.
    CreatedFolder,
}

/// The final when a standalone agent's processes still run in (or under) the
/// folder being removed, worded for `place`: dux never ends them, so the folder
/// is kept. `None` when none run. Blocking.
pub(crate) fn standalone_processes_keep_in(
    registry: &crate::process_sessions::AgentProcessRegistry,
    folder: &str,
    place: RemovalPlace,
) -> Option<crate::prose::Prose> {
    let sessions = registry.standalone_sessions_in(std::path::Path::new(folder));
    if sessions.is_empty() {
        return None;
    }
    let short_folder = crate::home_path::shorten_home(std::path::Path::new(folder));
    let running = match registry.running_members(&sessions, &[]) {
        Ok(running) => running,
        // A record still being written: fail closed, the folder is kept.
        Err(reason) => {
            return Some(match place {
                RemovalPlace::Worktree => crate::prose::Prose::new()
                    .text("the worktree at ")
                    .name(short_folder)
                    .text(format!(" was kept: {reason}.")),
                RemovalPlace::CreatedFolder => crate::prose::Prose::from(reason.as_str()),
            });
        }
    };
    if running.is_empty() {
        return None;
    }
    let started_in: Vec<String> = registry
        .folders_of(&sessions)
        .into_iter()
        .map(|folder| crate::home_path::shorten_home(&folder))
        .collect();
    let (some, are, them) = if running.len() == 1 {
        ("a process", "is", "it")
    } else {
        ("processes", "are", "them")
    };
    let described = crate::process_sessions::describe(&running);
    Some(match place {
        RemovalPlace::Worktree => {
            let mut prose = crate::prose::Prose::new()
                .text("the worktree at ")
                .name(&short_folder)
                .text(format!(
                    " was kept: {some} that a standalone agent started in "
                ));
            push_started_in_folders(&mut prose, &short_folder, &started_in);
            prose.push_text(format!(
                " {are} still running ({described}). dux never ends a standalone agent's \
                 processes; stop {them}, then remove the worktree from the worktree manager."
            ));
            prose
        }
        RemovalPlace::CreatedFolder => {
            let mut prose = crate::prose::Prose::new()
                .text(format!("{some} that a standalone agent started in "));
            push_started_in_folders(&mut prose, &short_folder, &started_in);
            prose.push_text(format!(
                " {are} still running ({described}), and dux never ends a standalone agent's \
                 processes; stop {them} first"
            ));
            prose
        }
    })
}

/// Append the places processes started in, replacing `short_folder` with "it"
/// and keeping it alongside any subfolders when processes started in both.
pub(crate) fn push_started_in_folders(
    prose: &mut crate::prose::Prose,
    short_folder: &str,
    started_in: &[String],
) {
    let has_self = started_in.iter().any(|folder| folder == short_folder);
    let other_folders: Vec<&str> = started_in
        .iter()
        .map(String::as_str)
        .filter(|folder| *folder != short_folder)
        .collect();
    if other_folders.is_empty() {
        prose.push_text("it");
    } else if has_self {
        prose.push_text(if other_folders.len() == 1 {
            "it and "
        } else {
            "it, "
        });
        prose.push_names(&other_folders);
    } else {
        prose.push_names(&other_folders);
    }
}

/// Remove trailing full stops from `prose` while keeping every name chip intact.
pub(crate) fn strip_trailing_period(prose: &crate::prose::Prose) -> crate::prose::Prose {
    let mut segments = prose.segments().to_vec();
    if let Some(crate::prose::ProseSegment::Text(last)) = segments.last_mut() {
        let trimmed = last.trim_end_matches('.');
        if trimmed.len() != last.len() {
            last.truncate(trimmed.len());
            if last.is_empty() {
                segments.pop();
            }
        }
    }
    crate::prose::Prose::from_segments(segments)
}

/// Why a removal kept a folder, carrying whether the reason already tells the
/// user what to do so callers never search its words for instructions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptReason {
    /// Reason alone; callers append their own next-step instruction.
    NeedsInstruction(crate::prose::Prose),
    /// Reason already tells the user what to do next.
    AlreadyInstructs(crate::prose::Prose),
    /// Programs dux started under another agent or terminal have the folder as
    /// their current folder. Its prose already tells the user what to do; a
    /// removal that can ask turns the programs into a question instead.
    Programs(Box<ProgramsKept>),
    /// Another git worktree is registered inside the folder, so removing it
    /// would delete that worktree too: the folder is kept, which is no
    /// failure. Its prose names that worktree and tells the user what to do.
    WorktreeInside(crate::prose::Prose),
    /// The worktree is not the one dux made, or dux cannot tell it is, so its folder and branch
    /// are left as they are, which is no failure. Its prose says why.
    NotTheOneMade(crate::prose::Prose),
    /// A folder other than the one dux made is at the worktree's path, so it stays with git's
    /// registration of whatever worktree is there, and every branch dux cannot show it created
    /// for the agent stays too, which is no failure. Its prose is whole sentences naming the
    /// folder and the branches.
    Replaced {
        /// What the removal did and left.
        prose: crate::prose::Prose,
        /// The worktree's path.
        worktree: std::path::PathBuf,
        /// Whether git still registers a worktree at the path.
        registration: crate::storage::Registration,
        /// What became of each branch the removal was asked to delete.
        branches: Vec<crate::branch_history::BranchOutcome>,
    },
    /// Nothing is at the worktree's path, so git's registration of whatever worktree it has
    /// there stays, and every branch dux cannot show it created for the agent with it, which
    /// is no failure. Its prose is whole sentences naming the worktree and its branches.
    FolderGone {
        /// What the removal did and left.
        prose: crate::prose::Prose,
        /// The worktree's path.
        worktree: std::path::PathBuf,
        /// Whether git still registers a worktree at the path.
        registration: crate::storage::Registration,
        /// What became of each branch the removal was asked to delete.
        branches: Vec<crate::branch_history::BranchOutcome>,
    },
}

/// How the reason a deleted agent's worktree stayed is worded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptSaid {
    /// As a clause that follows "its worktree was kept: ".
    WhyKept,
    /// As whole sentences that name the worktree, for a folder that is not there or is not the
    /// one dux made.
    Whole,
    /// As whole sentences that name the worktree, for one that was already gone: a success.
    AlreadyGone,
}

/// The programs that kept a folder, and the sentence for a surface that
/// cannot ask about them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramsKept {
    /// The programs, in the order dux found them.
    pub programs: Vec<crate::folder_programs::FolderProgram>,
    prose: crate::prose::Prose,
}

impl KeptReason {
    /// The structured prose carrying any occupant and path chips.
    pub fn prose(&self) -> &crate::prose::Prose {
        match self {
            Self::NeedsInstruction(prose)
            | Self::AlreadyInstructs(prose)
            | Self::WorktreeInside(prose)
            | Self::NotTheOneMade(prose)
            | Self::Replaced { prose, .. }
            | Self::FolderGone { prose, .. } => prose,
            Self::Programs(kept) => &kept.prose,
        }
    }

    /// The structured prose, by value.
    pub fn into_prose(self) -> crate::prose::Prose {
        match self {
            Self::NeedsInstruction(prose)
            | Self::AlreadyInstructs(prose)
            | Self::WorktreeInside(prose)
            | Self::NotTheOneMade(prose)
            | Self::Replaced { prose, .. }
            | Self::FolderGone { prose, .. } => prose,
            Self::Programs(kept) => kept.prose,
        }
    }

    /// What stands in a folder among the processes dux started, as a reason to
    /// keep it worded by `word`, which wraps the one-occupant sentence.
    fn from_occupancy(
        occupancy: crate::process_sessions::CwdOccupancy,
        word: impl FnOnce(crate::prose::Prose) -> crate::prose::Prose,
    ) -> Self {
        match occupancy {
            crate::process_sessions::CwdOccupancy::Programs(programs) => {
                let prose = word(
                    crate::process_sessions::CwdOccupancy::Programs(programs.clone())
                        .first_reason(),
                );
                Self::Programs(Box::new(ProgramsKept { programs, prose }))
            }
            crate::process_sessions::CwdOccupancy::Unsure(reason) => {
                Self::AlreadyInstructs(word(reason))
            }
        }
    }

    /// This reason with its sentence worded again by `word`, keeping the
    /// programs it names.
    fn reworded(self, word: impl FnOnce(&Self) -> crate::prose::Prose) -> Self {
        let prose = word(&self);
        match self {
            Self::Programs(mut kept) => {
                kept.prose = prose;
                Self::Programs(kept)
            }
            Self::NeedsInstruction(_) | Self::AlreadyInstructs(_) => Self::AlreadyInstructs(prose),
            Self::WorktreeInside(_) => Self::WorktreeInside(prose),
            Self::NotTheOneMade(_) => Self::NotTheOneMade(prose),
            Self::Replaced {
                worktree,
                registration,
                branches,
                ..
            } => Self::Replaced {
                prose,
                worktree,
                registration,
                branches,
            },
            Self::FolderGone {
                worktree,
                registration,
                branches,
                ..
            } => Self::FolderGone {
                prose,
                worktree,
                registration,
                branches,
            },
        }
    }

    /// Whether the worktree stays for a reason that is no failure: a worktree inside it, a
    /// folder that is not the one dux made, or a folder that is not there.
    pub(crate) fn keeps_without_failing(&self) -> bool {
        match self {
            Self::WorktreeInside(_)
            | Self::NotTheOneMade(_)
            | Self::Replaced { .. }
            | Self::FolderGone { .. } => true,
            Self::NeedsInstruction(_) | Self::AlreadyInstructs(_) | Self::Programs(_) => false,
        }
    }

    /// The plain-text spelling for logs and tests.
    pub fn plain(&self) -> String {
        self.prose().plain()
    }

    /// What became of each branch a removal that left the worktree's path as it is was asked
    /// to delete; empty for any other reason, which keeps every branch.
    pub(crate) fn branch_outcomes(&self) -> &[crate::branch_history::BranchOutcome] {
        match self {
            Self::FolderGone { branches, .. } | Self::Replaced { branches, .. } => branches,
            Self::NeedsInstruction(_)
            | Self::AlreadyInstructs(_)
            | Self::Programs(_)
            | Self::WorktreeInside(_)
            | Self::NotTheOneMade(_) => &[],
        }
    }

    /// How this reason is worded: a worktree that was already gone, with every branch the
    /// removal was asked to delete gone, is a success said in whole sentences; one asked for
    /// that stayed, for any reason, keeps it a warning that names it and says why. A branch
    /// that stays because its box was unticked or nobody asked is no reason to warn.
    pub fn said(&self) -> KeptSaid {
        match self {
            Self::FolderGone {
                registration: crate::storage::Registration::Unregistered,
                branches,
                ..
            } if !branches
                .iter()
                .any(crate::branch_history::BranchOutcome::stayed_though_asked) =>
            {
                KeptSaid::AlreadyGone
            }
            Self::FolderGone { .. } | Self::Replaced { .. } => KeptSaid::Whole,
            Self::NeedsInstruction(_)
            | Self::AlreadyInstructs(_)
            | Self::Programs(_)
            | Self::WorktreeInside(_)
            | Self::NotTheOneMade(_) => KeptSaid::WhyKept,
        }
    }
}

impl std::fmt::Display for KeptReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.plain())
    }
}

/// What still occupies a folder after a removal has waited: an agent being
/// created in it, or a process that was already running there. `None` when free.
pub(crate) fn occupant_after_wait(
    lease: &crate::worktree_ops::RemovalLease,
    registry: &crate::process_sessions::AgentProcessRegistry,
    live: &crate::process_sessions::AgentProcessRegistry,
    processes: &crate::engine::RemovalProcesses,
    stored: Option<(&std::path::Path, Option<&str>)>,
) -> Option<KeptReason> {
    if lease
        .holders()
        .contains(&crate::worktree_ops::WorktreeOpKind::CreateAgent)
    {
        return Some(KeptReason::NeedsInstruction(crate::prose::Prose::from(
            "an agent is being created in it",
        )));
    }
    // The one occupancy rule over the agents and projects as the session
    // database has them now; `stored` names the database and the agent being
    // removed, which is never in its own way.
    if let Some((db_path, removing)) = stored {
        match super::pending_removals::stored_occupant(db_path, lease.ops(), lease.path(), removing)
        {
            Ok(Some(occupant)) => return Some(occupant.reason_for(lease.path())),
            Ok(None) => {}
            Err(message) => {
                return Some(KeptReason::NeedsInstruction(crate::prose::Prose::from(
                    message.as_str(),
                )));
            }
        }
    }
    let unknown: Vec<_> = registry
        .sessions_in(lease.path())
        .into_iter()
        .filter(|session| !processes.sessions.contains(session))
        .collect();
    if !unknown.is_empty() {
        let alive = match registry.running_members(&unknown, &[]) {
            Ok(alive) => alive,
            Err(reason) => {
                return Some(KeptReason::AlreadyInstructs(crate::prose::Prose::from(
                    reason.as_str(),
                )));
            }
        };
        if !alive.is_empty() {
            return Some(KeptReason::NeedsInstruction(
                crate::prose::Prose::new().text(format!(
                    "something dux started there after the delete is running in it ({})",
                    crate::process_sessions::describe(&alive)
                )),
            ));
        }
    }
    // Where every process dux follows is standing NOW: a shell that was
    // `cd`'d into the folder while the removal waited occupies it too.
    live.cwd_occupancy(lease.path(), &processes.sessions)
        .map(|occupancy| KeptReason::from_occupancy(occupancy, |prose| prose))
}

/// How long a removal waits for the registry's writer to save what it knows
/// before git runs.
const RECORD_SAVE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The final when the registry's record could not be saved before git would run:
/// the worktree is kept rather than deleted ahead of a record a later start
/// recovers from. `None` once saved. Blocking.
pub(crate) fn record_not_saved(
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    folder: &str,
    place: RemovalPlace,
) -> Option<crate::prose::Prose> {
    if registries
        .iter()
        .all(|registry| registry.flush(RECORD_SAVE_WAIT))
    {
        return None;
    }
    Some(match place {
        RemovalPlace::Worktree => crate::prose::Prose::new()
            .text("the worktree at ")
            .name(crate::home_path::shorten_home(std::path::Path::new(folder)))
            .text(format!(
                " was kept: dux could not save its record of what it started there within {} \
                 seconds (the session database may be busy). Remove it from the worktree \
                 manager in a moment.",
                RECORD_SAVE_WAIT.as_secs()
            )),
        RemovalPlace::CreatedFolder => crate::prose::Prose::new().text(format!(
            "dux could not save its record of what it started there within {} seconds (the \
             session database may be busy)",
            RECORD_SAVE_WAIT.as_secs()
        )),
    })
}

/// The final when a process dux started still has the folder, or a folder inside
/// it, as its current directory: dux never ends it to make way, so the folder is
/// kept. `None` when nothing stands there. Blocking.
pub(crate) fn cwd_keeps_in(
    live: &crate::process_sessions::AgentProcessRegistry,
    folder: &str,
    processes: &crate::engine::RemovalProcesses,
    place: RemovalPlace,
) -> Option<crate::prose::Prose> {
    cwd_keeps_reason(live, folder, processes, place).map(KeptReason::into_prose)
}

/// [`cwd_keeps_in`], keeping the programs that stand there.
pub(crate) fn cwd_keeps_reason(
    live: &crate::process_sessions::AgentProcessRegistry,
    folder: &str,
    processes: &crate::engine::RemovalProcesses,
    place: RemovalPlace,
) -> Option<KeptReason> {
    let occupancy = live.cwd_occupancy(std::path::Path::new(folder), &processes.sessions)?;
    Some(KeptReason::from_occupancy(
        occupancy,
        |reason| match place {
            RemovalPlace::Worktree => crate::prose::Prose::new()
                .text("the worktree at ")
                .name(crate::home_path::shorten_home(std::path::Path::new(folder)))
                .text(" was kept: ")
                .then(reason)
                .text(", then remove the worktree from the worktree manager."),
            RemovalPlace::CreatedFolder => reason,
        },
    ))
}

/// The order every removal keeps before running git: holders finish, overlapping
/// removals finish, spawns register, the record flushes, then one last occupancy
/// look. git runs only after that look, since a look taken before a wait is stale.
#[cfg(test)]
pub(crate) fn wait_then_last_look(
    lease: &crate::worktree_ops::RemovalLease,
    folder: &str,
    wait: std::time::Duration,
    on_waiting: impl FnOnce(&[crate::worktree_ops::WorktreeOpKind]),
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    last_look: impl FnOnce() -> Option<KeptReason>,
) -> Result<(), crate::prose::Prose> {
    wait_then_last_look_in(
        lease,
        folder,
        wait,
        on_waiting,
        registries,
        RemovalPlace::Worktree,
        last_look,
    )
    .map_err(KeptReason::into_prose)
}

/// [`wait_then_last_look`], worded for `place`.
pub(crate) fn wait_then_last_look_in(
    lease: &crate::worktree_ops::RemovalLease,
    folder: &str,
    wait: std::time::Duration,
    on_waiting: impl FnOnce(&[crate::worktree_ops::WorktreeOpKind]),
    registries: &[&crate::process_sessions::AgentProcessRegistry],
    place: RemovalPlace,
    last_look: impl FnOnce() -> Option<KeptReason>,
) -> Result<(), KeptReason> {
    #[cfg(test)]
    removal_steps::note("holds");
    let holders = lease.holders();
    if !holders.is_empty() {
        on_waiting(&holders);
    }
    if let Err(still) = lease.wait_for_holders(wait) {
        let still = crate::worktree_ops::describe_holders(&still);
        return Err(match place {
            RemovalPlace::Worktree => KeptReason::AlreadyInstructs(
                crate::engine::removal::removal_wait_expired_message(lease.path(), wait, &still),
            ),
            RemovalPlace::CreatedFolder => {
                KeptReason::NeedsInstruction(crate::prose::Prose::new().text(format!(
                    "dux waited {} seconds for {still} in it to finish and it had not",
                    wait.as_secs()
                )))
            }
        });
    }
    // A removal of a folder around this one, or inside it, never runs at the
    // same time: wait for the earlier one.
    #[cfg(test)]
    removal_steps::note("claims");
    if !lease.wait_for_overlapping_removals(wait) {
        return Err(match place {
            RemovalPlace::Worktree => KeptReason::AlreadyInstructs(
                crate::prose::Prose::new()
                    .text("the worktree at ")
                    .name(crate::home_path::shorten_home(std::path::Path::new(folder)))
                    .text(format!(
                        " was kept: a removal of a folder around or inside it was still \
                         running after {}s. Remove it from the worktree manager once that has \
                         finished.",
                        wait.as_secs()
                    )),
            ),
            RemovalPlace::CreatedFolder => {
                KeptReason::NeedsInstruction(crate::prose::Prose::new().text(format!(
                    "a removal of a folder around or inside it was still running after {}s",
                    wait.as_secs()
                )))
            }
        });
    }
    // A spawn that began before the claim registers its session in a
    // moment; nothing new can begin now that the folder is claimed.
    #[cfg(test)]
    removal_steps::note("spawns");
    let _ = look_again_at_folders(registries, &[]);
    for registry in registries {
        if !registry.wait_for_spawns(
            std::path::Path::new(folder),
            crate::process_sessions::SPAWN_WAIT,
        ) {
            return Err(kept_after_wait(
                place,
                folder,
                KeptReason::NeedsInstruction(crate::prose::Prose::from(
                    "something dux is starting in it has not finished starting",
                )),
            ));
        }
    }
    // The record a later start recovers from is never behind a deletion that
    // already happened, the sessions just registered included.
    #[cfg(test)]
    removal_steps::note("flush");
    if let Some(message) = record_not_saved(registries, folder, place) {
        return Err(match place {
            RemovalPlace::Worktree => KeptReason::AlreadyInstructs(message),
            RemovalPlace::CreatedFolder => KeptReason::NeedsInstruction(message),
        });
    }
    #[cfg(test)]
    removal_steps::note("look");
    // Last: nothing new can take the folder under the claim, so whatever is
    // found here arrived before it and has not gone, and keeps the folder.
    let looked = last_look();
    match looked {
        Some(occupant) => Err(kept_after_wait(place, folder, occupant)),
        None => Ok(()),
    }
}

/// [`occupied_after_wait_message`] for a worktree; the occupant alone for a
/// folder dux created.
fn kept_after_wait(place: RemovalPlace, folder: &str, occupant: KeptReason) -> KeptReason {
    match (place, occupant) {
        // The delete's final names the worktree it kept for one inside it.
        (RemovalPlace::Worktree, kept) if kept.keeps_without_failing() => kept,
        (RemovalPlace::Worktree, occupant) => {
            occupant.reworded(|occupant| occupied_after_wait_message(folder, occupant))
        }
        (RemovalPlace::CreatedFolder, occupant) => occupant,
    }
}

/// Run `remove` after `look` ([`wait_then_last_look_in`]), pausing and checking
/// again before one retry on a retryable git refusal. Blocking.
#[cfg(test)]
pub(crate) fn remove_after_last_look<T>(
    look: impl Fn() -> Result<(), StatusText>,
    remove: impl Fn() -> anyhow::Result<T>,
) -> Result<T, StatusText> {
    remove_after_last_look_with(look, remove, |e| StatusText::plain(format!("{e:#}")))
}

/// [`remove_after_last_look`] with a caller-chosen error type.
pub(crate) fn remove_after_last_look_with<T, E>(
    look: impl Fn() -> Result<(), E>,
    remove: impl Fn() -> anyhow::Result<T>,
    classify: impl Fn(anyhow::Error) -> E,
) -> Result<T, E> {
    look()?;
    match remove() {
        Err(err)
            if err
                .downcast_ref::<crate::git::RemovalWorthRetrying>()
                .is_some() =>
        {
            std::thread::sleep(crate::git::WORKTREE_REMOVAL_RETRY_PAUSE);
            look()?;
            remove().map_err(classify)
        }
        other => other.map_err(classify),
    }
}

/// Test-only: hold a removal's process snapshot, per engine (keyed by its
/// session database), so a test can let something happen before it is taken.
#[cfg(test)]
pub(crate) mod removal_snapshot_hooks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::Duration;

    static DELAYS: Mutex<Option<HashMap<PathBuf, Duration>>> = Mutex::new(None);

    pub(crate) fn delay_for(db_path: &Path, delay: Duration) {
        DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert_with(HashMap::new)
            .insert(db_path.to_path_buf(), delay);
    }

    pub(super) fn delay(db_path: &Path) {
        let delay = DELAYS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|delays| delays.get(db_path).copied());
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
    }
}

/// Test-only: hold a removal's first look at who stands in a folder until a
/// session is registered there, so a test can order a late registration
/// before that look.
#[cfg(test)]
pub(crate) mod first_look_hooks {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static FOLDERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    pub(crate) fn hold_until_registered_in(folder: &Path) {
        FOLDERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(folder.to_path_buf());
    }

    /// Wait, at most 10 s, until `registry` has a session in `folder` when a
    /// test asked for it.
    pub(super) fn hold(registry: &crate::process_sessions::AgentProcessRegistry, folder: &Path) {
        let held = FOLDERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|held| held == folder);
        let deadline = Instant::now() + Duration::from_secs(10);
        while held && registry.sessions_in(folder).is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The steps [`wait_then_last_look`] took, in order, on this thread (test
/// builds only), so a test can pin the order.
#[cfg(test)]
pub(crate) mod removal_steps {
    std::thread_local! {
        static STEPS: std::cell::RefCell<Vec<&'static str>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    pub(crate) fn note(step: &'static str) {
        STEPS.with(|steps| steps.borrow_mut().push(step));
    }

    pub(crate) fn take() -> Vec<&'static str> {
        STEPS.with(|steps| std::mem::take(&mut *steps.borrow_mut()))
    }
}

/// The final when the folder turned out to be in use after the removal's
/// wait: it is kept, whole. Appends an instruction only when `occupant` lacks one.
pub(crate) fn occupied_after_wait_message(
    worktree_path: &str,
    occupant: &KeptReason,
) -> crate::prose::Prose {
    let short = crate::home_path::shorten_home(std::path::Path::new(worktree_path));
    let prose = crate::prose::Prose::new()
        .text("the worktree at ")
        .name(short)
        .text(" was kept: ")
        .then(strip_trailing_period(occupant.prose()));
    match occupant {
        KeptReason::AlreadyInstructs(_)
        | KeptReason::Programs(_)
        | KeptReason::WorktreeInside(_)
        | KeptReason::NotTheOneMade(_)
        | KeptReason::Replaced { .. }
        | KeptReason::FolderGone { .. } => prose.text("."),
        KeptReason::NeedsInstruction(_) => prose.text(
            ". Remove it from the worktree manager once that has finished, if you still want it \
             gone.",
        ),
    }
}

/// Clear a pending removal's row from a worker thread, on a connection of its
/// own, settling its worktree's record by `look`; answers the mark the removal took on
/// that record. A failure is logged: the next start re-runs an already-done removal,
/// which git answers as a no-op.
pub(crate) fn forget_pending_removal_in(
    db_path: &std::path::Path,
    session_id: &str,
    look: Option<crate::storage::WorktreeLook>,
) -> Option<crate::storage::RemovalMark> {
    crate::storage::SessionStore::open_live(db_path)
        .and_then(|store| store.delete_pending_worktree_removal_settled(session_id, look))
        .inspect_err(|err| {
            logger::warn(&format!(
                "could not clear the finished worktree removal of agent {session_id}: {err:#}"
            ));
        })
        .ok()
        .flatten()
}

/// [`forget_pending_removal_in`] once the removal ran, leaving the record of its worktree
/// at `worktree` to be settled by a look on a thread of its own. Blocking.
pub(crate) fn forget_ran_removal_in(db_path: &std::path::Path, session_id: &str, worktree: &str) {
    let mark = forget_pending_removal_in(db_path, session_id, None);
    crate::agent_job::settle_removal_record_later(db_path.to_path_buf(), worktree.into(), mark);
}

/// Clear the pending removal of agent `session_id` in `managed`'s worktree once it ended with
/// `outcome`, settling the record it marked: by what a removal whose folder was gone found,
/// else by a look at the folder.
pub(crate) fn forget_finished_removal(
    db_path: &std::path::Path,
    session_id: &str,
    managed: &crate::model::ManagedWorkspace,
    outcome: &Result<RemovedBranches, KeptReason>,
) {
    match outcome {
        Err(KeptReason::FolderGone { registration, .. }) => {
            forget_removal_with_folder_gone(db_path, session_id, *registration);
        }
        Ok(_) | Err(_) => forget_ran_removal_in(db_path, session_id, &managed.worktree_path),
    }
}

/// Clear the pending removal of agent `session_id` that found its worktree's folder gone, on
/// a connection of its own, settling the record it marked as `registration` says. A failure
/// is logged.
fn forget_removal_with_folder_gone(
    db_path: &std::path::Path,
    session_id: &str,
    registration: crate::storage::Registration,
) {
    if let Err(err) = crate::storage::SessionStore::open_live(db_path).and_then(|store| {
        store.delete_pending_worktree_removal_folder_gone(session_id, registration)
    }) {
        logger::warn(&format!(
            "could not clear the finished worktree removal of agent {session_id}: {err:#}"
        ));
    }
}

/// How long a removal waits for the delete's own process snapshot. Only bounds a
/// thread that never ran; taking the snapshot takes milliseconds.
const REMOVAL_SNAPSHOT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// End everything dux started for a deleted agent before its worktree is
/// removed, or say why the removal is not going ahead. An `Err` keeps the
/// worktree: a [`crate::git::WorktreeMounted`] when another filesystem is
/// mounted at or inside it, or the sentence naming what refused to die.
/// Blocking: runs on the removal worker.
///
/// A mount is found first, so nothing there is ended for a removal that will
/// be refused.
pub(crate) fn end_agent_processes_before_removal(
    processes: &crate::engine::RemovalProcesses,
    registry: &crate::process_sessions::AgentProcessRegistry,
    worktree_path: &str,
) -> Result<(), anyhow::Error> {
    // A mount is never something to end processes for: the folder and what
    // runs in it are kept together.
    if let Err(kept) = crate::agent_folders::mount_inside(std::path::Path::new(worktree_path)) {
        return Err(anyhow::Error::new(crate::git::WorktreeMounted::from_kept(
            std::path::Path::new(worktree_path),
            &kept,
        )));
    }
    let deadline = std::time::Instant::now() + REMOVAL_SNAPSHOT_WAIT;
    let mut snapshot = loop {
        if let Some(found) = processes.snapshot.get() {
            break found.clone();
        }
        if std::time::Instant::now() >= deadline {
            logger::warn(&format!(
                "removing {worktree_path} without the snapshot of the agent's processes taken \
                 when the delete began; their sessions are still ended"
            ));
            break Vec::new();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    // What dux saw still running in each session when its leader exited: with
    // the leader gone, that is the only evidence a member is dux's.
    registry.wait_for_recordings(&processes.sessions, REMOVAL_SNAPSHOT_WAIT);
    snapshot.extend(registry.survivors_of(&processes.sessions));
    let outcome = crate::process_sessions::purge(
        &mut crate::process_sessions::SystemProcesses,
        &processes.sessions,
        &snapshot,
        processes.grace,
    );
    match outcome {
        crate::process_sessions::PurgeOutcome::Clean { stopped } => {
            if stopped > 0 {
                logger::info(&format!(
                    "stopped {} the deleted agent left running before removing {worktree_path}",
                    crate::text::count_of_with(stopped, "process", "processes")
                ));
            }
            Ok(())
        }
        crate::process_sessions::PurgeOutcome::Survivors(rows) => {
            let message = survivors_kept_worktree_message(worktree_path, &rows);
            logger::warn(&message);
            Err(anyhow::Error::msg(message))
        }
        crate::process_sessions::PurgeOutcome::Unreadable(why) => {
            let path = crate::home_path::shorten_home(std::path::Path::new(worktree_path));
            let message = format!(
                "the worktree at {path} was kept, untouched: dux could not read the process \
                 list ({why}), so it could not stop what the agent started there or confirm \
                 that nothing is still writing into it. Try the delete again in a moment."
            );
            logger::warn(&message);
            Err(anyhow::Error::msg(message))
        }
    }
}

/// The final when something dux started for a deleted agent would not stop:
/// the worktree is kept whole rather than deleted out from under it.
pub fn survivors_kept_worktree_message(
    worktree_path: &str,
    rows: &[crate::process_sessions::ProcRow],
) -> String {
    let path = crate::home_path::shorten_home(std::path::Path::new(worktree_path));
    format!(
        "the worktree at {path} was kept, untouched: {} that the agent started there \
         would not stop, even after SIGKILL ({}). Deleting a folder something is still \
         writing into leaves a half-removed folder behind, so nothing was deleted. Stop \
         {}, then remove the worktree from the worktree manager.",
        if rows.len() == 1 {
            "a process"
        } else {
            "processes"
        },
        crate::process_sessions::describe(rows),
        if rows.len() == 1 { "it" } else { "them" },
    )
}

/// The refusal for a delete that asked dux to remove a standalone agent's
/// folder, shared by both delete paths so they word it the same. It names the
/// folder and says what to do instead of only saying no.
pub(crate) fn standalone_delete_directory_refusal(
    agent_name: &str,
    right: &crate::model::FolderRemovalRight<'_>,
) -> StatusText {
    match right {
        crate::model::FolderRemovalRight::CreatedByDux { path, .. } => crate::status_text![
            "Agent ",
            q(agent_name),
            " is a standalone agent: it runs in ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            ", a folder dux created for it, not a worktree. Choose to delete its folder \
             instead to remove it with the agent."
        ],
        crate::model::FolderRemovalRight::ChosenByUser { path } => crate::status_text![
            "Agent ",
            q(agent_name),
            " is a standalone agent: it runs in ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            ", a folder you chose, \
             and dux never removes it. Delete the agent on its own to remove dux's \
             record of it, and remove the folder yourself if you no longer want it."
        ],
        crate::model::FolderRemovalRight::ExternalWorktree { path } => crate::status_text![
            "Agent ",
            q(agent_name),
            " runs in ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            ", a worktree you made, and dux never removes it or its branch. Delete the agent \
             on its own to remove dux's record of it, and remove the worktree yourself with \
             git if you no longer want it."
        ],
        crate::model::FolderRemovalRight::NotAFolder => crate::status_text![
            "Agent ",
            q(agent_name),
            " runs in a worktree, so there is no standalone folder to remove."
        ],
    }
}

/// The refusal for a request to delete an agent's folder when dux did not
/// create it. Nothing is deleted, the agent included.
pub(crate) fn folder_delete_refusal(
    agent_name: &str,
    right: &crate::model::FolderRemovalRight<'_>,
) -> StatusText {
    match right {
        crate::model::FolderRemovalRight::ChosenByUser { path } => crate::status_text![
            "dux did not delete agent ",
            q(agent_name),
            ": you asked for its folder ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            " to be deleted too, but that is a folder you chose, and dux only deletes \
             folders it created. Delete the agent without its folder; the folder stays as it is."
        ],
        crate::model::FolderRemovalRight::ExternalWorktree { path } => crate::status_text![
            "dux did not delete agent ",
            q(agent_name),
            ": you asked for its folder ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            " to be deleted too, but that is a worktree you made, and dux only deletes \
             folders it created. Delete the agent without its folder; the worktree and its \
             branch stay as they are."
        ],
        crate::model::FolderRemovalRight::NotAFolder => crate::status_text![
            "dux did not delete agent ",
            q(agent_name),
            ": you asked for its folder to be deleted too, but it runs in a worktree, not \
             in a folder dux created for a standalone agent. Choose whether to remove its \
             worktree instead."
        ],
        // Not a refusal: the folder is dux's to delete. Callers never ask.
        crate::model::FolderRemovalRight::CreatedByDux { path, .. } => crate::status_text![
            "dux can delete the folder ",
            q(crate::home_path::shorten_home(std::path::Path::new(path))),
            " of agent ",
            q(agent_name),
            "."
        ],
    }
}

/// Whether a delete request asks for any branch to be deleted: a ticked box,
/// or the single answer of a caller that predates the boxes.
fn asks_to_delete_a_branch(request: &crate::branch_history::BranchDeleteRequest) -> bool {
    let asks = |answer: &crate::branch_history::BoxAnswer| match answer {
        crate::branch_history::BoxAnswer::Delete(_) | crate::branch_history::BoxAnswer::Legacy => {
            true
        }
        crate::branch_history::BoxAnswer::Unasked
        | crate::branch_history::BoxAnswer::Keep
        | crate::branch_history::BoxAnswer::NotChecked { .. }
        | crate::branch_history::BoxAnswer::NotOffered => false,
    };
    asks(&request.current) || asks(&request.others)
}

/// The refusal for a request to delete the branch of an agent in a worktree
/// the person made, on `branch`, empty when none is checked out. Nothing is
/// deleted, the agent included.
pub(crate) fn external_branch_delete_refusal(
    agent_name: &str,
    worktree: &str,
    branch: &str,
) -> StatusText {
    let worktree = crate::home_path::shorten_home(std::path::Path::new(worktree));
    if branch.is_empty() {
        return crate::status_text![
            "dux did not delete agent ",
            q(agent_name),
            ": you asked for its branch to be deleted too, but it runs in ",
            n(worktree),
            ", a worktree you made with no branch checked out, and dux never deletes a branch \
             of a worktree you made. Delete the agent without its branch; the worktree stays as \
             it is."
        ];
    }
    crate::status_text![
        "dux did not delete agent ",
        q(agent_name),
        ": you asked for its branch ",
        q(branch),
        " to be deleted too, but that branch is checked out in ",
        n(worktree),
        ", a worktree you made, and dux never deletes its branch. Delete the agent without \
         its branch; the worktree and its branch stay as they are."
    ]
}

/// What deleting a standalone agent does with its folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderOnDelete {
    /// Delete the folder with the agent. Only a folder dux created can be;
    /// for any other the delete is refused.
    Remove,
    /// Leave the folder where it is.
    Keep,
    /// Nobody was asked, so who made the folder decides: a folder dux created
    /// goes with the agent, and one the user chose stays.
    Unasked,
}

impl FolderOnDelete {
    /// The answer a request carries: `None` when nobody was asked.
    pub fn from_answer(answer: Option<bool>) -> Self {
        match answer {
            Some(true) => Self::Remove,
            Some(false) => Self::Keep,
            None => Self::Unasked,
        }
    }
}

/// What became of a standalone agent's folder when the agent was deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderFate {
    /// The user chose the folder, and dux left it untouched.
    KeptChosen,
    /// dux created the folder and kept it, as asked.
    KeptCreated,
    /// dux created the folder and kept it, because another agent uses it.
    KeptShared {
        /// The other agent, by its label.
        agent: String,
    },
    /// dux created the folder and deletes it once the agent has stopped.
    Deleting,
}

/// What happened to the session's worktree during deletion. Each variant maps to
/// a user-facing status message, and the illegal "delete requested, no siblings,
/// no result" state has no representation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorktreeRemoval {
    /// Deletion NOT requested; worktree shared with sibling sessions.
    PreservedShared,
    /// Deletion NOT requested; no siblings: worktree left at its path.
    PreservedOrphan,
    /// Deletion requested but skipped because siblings still use the worktree.
    SkippedForSiblings,
    /// Worktree removed. `branches` carries git's report for every branch the
    /// removal targeted, or that they were kept as not dux's to delete.
    Performed {
        /// What became of each branch the removal targeted.
        branches: RemovedBranches,
    },
    /// There was no worktree because this was a STANDALONE agent: deleting it
    /// removed dux's record and nothing else. The folder is carried so the
    /// message can name it.
    NothingToRemove {
        /// The folder the agent ran in, home-shortened.
        folder_label: String,
        /// What became of the folder.
        folder: FolderFate,
    },
    /// The agent ran in a worktree the person made: deleting it removed dux's
    /// record, and the worktree and its branch stay as they are.
    KeptAsYours {
        /// The worktree, home-shortened.
        worktree_label: String,
    },
}

impl WorktreeRemoval {
    /// Whether git refused to delete one of the branches, which leaves it on
    /// disk for the user to remove by hand. Only a performed removal can refuse.
    pub fn refused_a_branch(&self) -> bool {
        matches!(
            self,
            WorktreeRemoval::Performed { branches } if branches.refused_a_branch()
        )
    }

    /// Derive the removal outcome for an inline decision. `performed` is `Some`
    /// exactly when git removed the worktree and no other agent shares it.
    fn from_decision(
        session: &AgentSession,
        worktree: WorktreeOnDelete,
        folder_on_delete: FolderOnDelete,
        sharing: WorktreeSharing,
        performed: Option<RemovedBranches>,
    ) -> Self {
        // A standalone agent never had a worktree, and a worktree the person made
        // is never removed, so answer off the workspace rather than infer it
        // from `performed.is_none()`, which is also true of every managed
        // delete that declined to remove one.
        let folder = match &session.workspace {
            crate::model::AgentWorkspace::Folder(folder) => Some(folder),
            crate::model::AgentWorkspace::External(external) => {
                return WorktreeRemoval::KeptAsYours {
                    worktree_label: crate::home_path::shorten_home(std::path::Path::new(
                        &external.worktree_path,
                    )),
                };
            }
            crate::model::AgentWorkspace::Managed(_) => None,
        };
        if let Some(folder) = folder {
            let fate = match (folder.origin, folder_on_delete, sharing) {
                (crate::model::FolderOrigin::Chosen, _, _) => FolderFate::KeptChosen,
                (
                    crate::model::FolderOrigin::CreatedByDux(_),
                    _,
                    WorktreeSharing::SharedWithAnotherAgent { agent },
                ) => FolderFate::KeptShared { agent },
                (
                    crate::model::FolderOrigin::CreatedByDux(_),
                    FolderOnDelete::Keep | FolderOnDelete::Unasked,
                    WorktreeSharing::Alone,
                ) => FolderFate::KeptCreated,
                (
                    crate::model::FolderOrigin::CreatedByDux(_),
                    FolderOnDelete::Remove,
                    WorktreeSharing::Alone,
                ) => FolderFate::Deleting,
            };
            return WorktreeRemoval::NothingToRemove {
                folder_label: crate::home_path::shorten_home(std::path::Path::new(
                    &folder.folder_path,
                )),
                folder: fate,
            };
        }
        match (worktree, sharing, performed) {
            (_, _, Some(branches)) => WorktreeRemoval::Performed { branches },
            (WorktreeOnDelete::Remove, WorktreeSharing::SharedWithAnotherAgent { .. }, None) => {
                WorktreeRemoval::SkippedForSiblings
            }
            (WorktreeOnDelete::Keep, WorktreeSharing::SharedWithAnotherAgent { .. }, None) => {
                WorktreeRemoval::PreservedShared
            }
            // A kept worktree with no siblings is an orphan. A delete requested
            // with no siblings where git did not run is impossible by the
            // caller's contract, so answer the most truthful preserved state.
            (WorktreeOnDelete::Keep | WorktreeOnDelete::Remove, WorktreeSharing::Alone, None) => {
                WorktreeRemoval::PreservedOrphan
            }
        }
    }
}

/// What deleting an agent does with the agent's worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeOnDelete {
    /// Remove the worktree with the agent, unless another agent shares it.
    Remove,
    /// Leave the worktree where it is.
    Keep,
}

/// Whether another agent works in the same worktree or folder as the one
/// being deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
enum WorktreeSharing {
    /// Another agent shares it, so it stays.
    SharedWithAnotherAgent {
        /// The first other agent found, by its label.
        agent: String,
    },
    /// No other agent works in it.
    Alone,
}

/// Result of `Engine::finish_delete_session`: the deleted session and project
/// the App needs for its view follow-up and status message.
#[derive(Debug)]
pub struct FinishDeleteSessionOutcome {
    /// The agent deleted.
    pub session: AgentSession,
    /// Its project, when it had one dux still knows.
    pub project: Option<Project>,
    /// Whether another agent still works in the same worktree.
    pub other_sessions_on_worktree: bool,
    /// Whether the project still has agents.
    pub project_still_has_sessions: bool,
}

/// Result of `Engine::begin_delete_session`: how the delete began.
#[derive(Debug)]
pub enum BeginDeleteSessionOutcome {
    /// `pending_deletions` already contains this session: App emits the
    /// "already in progress" error.
    AlreadyInFlight,
    /// Session or project lookup failed: silent no-op (preserves the
    /// original early-return behaviour).
    NotFound,
    /// A tab of this session still has a launch in flight, invisible to the
    /// live-tab check, so deleting now could remove the worktree from under the
    /// still-spawning process. The caller shows a "try again" error.
    TabLaunching,
    /// Worktree-removing delete: the Engine has signalled the agent and its
    /// terminals and captured the removal to run once they exit. The caller
    /// vanishes the session now and mints its keyed busy from `busy_message`.
    AsyncStarted {
        /// The busy the caller shows while the removal waits.
        busy_message: StatusText,
    },
    /// The delete is looking for another filesystem mounted at or inside the
    /// agent's worktree before it ends anything; the engine carries it on from
    /// there and reports it as a later [`EventReaction::BeginDeleteSessionView`]
    /// or a refusal. The caller shows the busy and does nothing else.
    Checking {
        /// The keyed busy the check shows until it is settled.
        busy: StatusUpdate,
    },
    /// Inline path: no worktree removal is needed, so the caller completes the
    /// delete through `finish_delete_session`.
    Inline {
        /// What happened to the worktree.
        removal: WorktreeRemoval,
    },
    /// The caller asked to remove a folder dux may not remove, so nothing was
    /// deleted, not even the agent record. The one arm where the delete itself
    /// did not happen.
    Refused {
        /// Why the delete was refused.
        message: StatusText,
    },
}

/// View follow-up data for a `Command::FinishDeleteSession`. Wraps the
/// engine outcome with the App-context fields needed for status formatting.
#[derive(Debug)]
pub struct FinishDeleteSessionView {
    /// The agent deleted.
    pub session_id: String,
    /// What the engine removed.
    pub outcome: FinishDeleteSessionOutcome,
    /// What happened to its worktree.
    pub removal: WorktreeRemoval,
    /// Whether the surface reports a status; `false` when it keys its own.
    pub update_status: bool,
}

/// View follow-up for `Command::BeginDeleteSession`: the engine outcome plus the
/// App-context fields for status and the inline cleanup.
#[derive(Debug)]
pub struct BeginDeleteSessionView {
    /// The agent being deleted.
    pub session_id: String,
    /// How the delete began.
    pub outcome: BeginDeleteSessionOutcome,
    /// Who asked for the delete, which decides who carries it on.
    pub asked_by: DeleteAskedBy,
    /// Whom the delete's statuses reach: the scope of the request that asked.
    pub scope: crate::statusline::StatusScope,
}

/// Who asked for an agent's delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteAskedBy {
    /// The web layer asked, for a browser or the command line; it carries the
    /// delete on.
    Browser,
    /// Another surface asked; whoever drains the worker event carries it on.
    OtherSurface,
}

/// View follow-up for `Command::DispatchAgentLaunch`: `launched` says whether a
/// worker started, `status` is set only on the already-in-flight path, and
/// `session_id` is populated either way.
#[derive(Debug)]
pub struct DispatchAgentLaunchView {
    /// The agent the launch was for.
    pub session_id: String,
    /// The tab whose launch was dispatched (the slot tab id for the session-slot tab).
    pub tab_id: String,
    /// Whether a launch worker was started.
    pub launched: bool,
    /// Whether no launch started because of dux's own failure (its worker
    /// thread could not start, or the record it starts from could not be
    /// saved) rather than a refusal of the launch.
    pub failed: bool,
    /// The status to show when no launch started.
    pub status: Option<StatusUpdate>,
}

/// View follow-up for `Command::DeleteTerminal`: the App clears
/// `active_terminal_id` if it matches.
#[derive(Debug)]
pub struct DeleteTerminalView {
    /// The terminal closed.
    pub terminal_id: String,
}

/// Ends, when dropped, the reservations a launch holds against attaching to the
/// agents it stops: its report has come back by then.
struct LaunchReservations {
    attachments: crate::attachments::Attachments,
    key: String,
}

impl LaunchReservations {
    fn of(engine: &Engine, tab_id: &str) -> Self {
        Self {
            attachments: engine.attachments.clone(),
            key: crate::operations::launch_binding_key(tab_id),
        }
    }
}

impl Drop for LaunchReservations {
    fn drop(&mut self) {
        self.attachments.finish_key(&self.key);
    }
}

impl Engine {
    /// Whether starting `starting` stops `other`: only two agents on one managed working copy,
    /// which holds one running agent at a time; a shared standalone folder never. Paths compare
    /// canonically, so a symlinked spelling is the same worktree.
    pub fn start_would_stop(starting: &AgentSession, other: &AgentSession) -> bool {
        starting.id != other.id
            && !starting.workspace.takes_other_agents()
            && !other.workspace.takes_other_agents()
            && crate::project_browser::same_directory(starting.directory(), other.directory())
    }

    /// Find another session that starting `starting` would stop and that has a running provider,
    /// and detach it, clearing its tabs' runtime. Returns its id and label for the caller's status.
    pub fn detach_conflicting_worktree_session(
        &mut self,
        starting: &AgentSession,
    ) -> Option<DetachedSession> {
        let conflicting = self
            .sessions
            .iter()
            .find(|s| {
                Self::start_would_stop(starting, s)
                    // Tab-aware: a conflicting session's slot tab may be dead
                    // while an extra tab is still live, and `providers` is tab-keyed.
                    && self
                        .tab_ids_for_session(&s.id)
                        .iter()
                        .any(|id| self.providers.contains_key(id))
            })
            .cloned()?;

        let label = conflicting.display_label();
        let provider = conflicting.provider.as_str().to_string();
        // Tear down every tab of the conflicting agent: one left running would
        // keep holding the contested worktree. Keep its `agent_tabs` rows, since
        // the session still exists, and drop the tabs' `pty_activity`/`pty_input`.
        self.clear_session_tab_runtime(&conflicting.id);
        if self.mark_session_status(&conflicting.id, SessionStatus::Detached) {
            self.update_pr_sync_sessions();
        }

        logger::info(&format!(
            "auto-detached {provider} agent \"{label}\" to avoid worktree conflict",
        ));
        Some(DetachedSession {
            id: conflicting.id,
            label,
        })
    }
}

/// What became of the client `insert_launched_provider` was handed: it took the
/// tab, or it was dropped because a live process already held it. Named rather
/// than a bare `bool` so the caller's follow-up reads as its question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LaunchedProviderInsert {
    /// The launched client is the tab's provider now.
    Kept,
    /// The launched client (and its just-spawned child) was dropped; the process
    /// in this tab is the one that was already there.
    Dropped,
}

impl LaunchedProviderInsert {
    fn kept(self) -> bool {
        matches!(self, LaunchedProviderInsert::Kept)
    }
}

impl Engine {
    /// Combine a launch View reaction with the create op's resolved final, which
    /// rides alongside it as a `Multi` so both surfaces apply the same keyed final.
    fn launch_view_with_final(
        view: EventReaction,
        create_final: Option<ResolvedFinal>,
    ) -> EventReaction {
        match create_final {
            Some(resolved) => EventReaction::Multi(vec![view, resolved.into_reaction()]),
            None => view,
        }
    }

    fn missing_provider_launch_notice(
        request: &crate::worker::AgentLaunchRequest,
    ) -> Option<crate::status_text::StatusText> {
        let missing = request.replaced_missing_provider.as_deref()?;
        // A start-up reopen follows the load, whose missing-provider warning
        // already names this agent; a second, unkeyed one would replace it.
        if matches!(
            request.kind,
            AgentLaunchKind::Create { .. }
                | AgentLaunchKind::ResumeFallback { .. }
                | AgentLaunchKind::StartupAutoReopen
        ) {
            return None;
        }
        let label = request.session.display_label();
        let subject = if matches!(request.kind, AgentLaunchKind::Tab { .. }) {
            crate::provider::MissingProviderStartSubject::Tab(&label)
        } else {
            crate::provider::MissingProviderStartSubject::Agent(&label)
        };
        Some(crate::provider::missing_provider_start_notice(
            subject,
            missing,
            request.provider.as_str(),
        ))
    }

    /// `reaction`, followed by what the parked launches that no longer wait do
    /// as they are dispatched again.
    fn with_parked_launches_dispatched(&mut self, reaction: EventReaction) -> EventReaction {
        self.dispatch_parked_launches()
            .into_iter()
            .fold(reaction, |done, next| match done {
                EventReaction::Nothing => next,
                done => Self::combine_reactions(done, next),
            })
    }

    fn combine_reactions(first: EventReaction, second: EventReaction) -> EventReaction {
        match (first, second) {
            (EventReaction::Multi(mut items), EventReaction::Multi(more)) => {
                items.extend(more);
                EventReaction::Multi(items)
            }
            (EventReaction::Multi(mut items), other) => {
                items.push(other);
                EventReaction::Multi(items)
            }
            (other, EventReaction::Multi(mut items)) => {
                items.insert(0, other);
                EventReaction::Multi(items)
            }
            (a, b) => EventReaction::Multi(vec![a, b]),
        }
    }

    /// Resolve the shared create op (if one is stashed) against `outcome`, popping
    /// it from the registry. Returns the keyed final for `launch_view_with_final`.
    fn resolve_create_op(
        &mut self,
        status_op_id: &str,
        outcome: &CreateLaunchOutcome,
    ) -> Option<ResolvedFinal> {
        self.pending_create_ops
            .remove(status_op_id)
            .map(|op| op.resolve(outcome))
    }

    /// Put a freshly launched provider under its tab id unless a live one is
    /// already there: the new client and its child are dropped rather than
    /// displacing the process already running. Answers whether it joined the tab.
    #[must_use]
    fn insert_launched_provider(
        &mut self,
        tab_id: &TabId,
        client: crate::pty::PtyClient,
    ) -> LaunchedProviderInsert {
        if let Some(running) = self.providers.get(tab_id)
            && running.is_live()
        {
            let describe =
                |pid: Option<u32>| pid.map_or_else(|| "unknown".to_string(), |pid| pid.to_string());
            logger::warn(&format!(
                "dropping the PTY just launched for tab {tab_id} (process {}): \
                 process {} is already running in it",
                describe(client.child_process_id()),
                describe(running.child_process_id()),
            ));
            return LaunchedProviderInsert::Dropped;
        }
        // Remembered for the agent's whole life, so a later worktree removal
        // can end whatever this run leaves behind after it exits.
        if let (Some(session_id), Some(process)) = (
            self.owning_session_for_tab(tab_id.as_str()),
            client.process_session(),
        ) {
            let never_ended_by_a_removal = self
                .session_by_id(&session_id)
                .is_some_and(|session| !session.workspace.removal_ends_its_processes());
            if never_ended_by_a_removal {
                self.process_registry
                    .register_standalone(&session_id, process, client.spawn_dir());
            } else {
                self.process_registry
                    .register(&session_id, process, client.spawn_dir());
            }
            client.set_leader_exit_hook(self.process_registry.leader_exit_hook(process));
            let registry = self.process_registry.clone();
            client.set_recorded_members(Box::new(move || registry.survivors_of(&[process])));
            if let Some(session) = self.session_by_id(&session_id) {
                self.process_registry.label(
                    process,
                    crate::prose::Prose::new()
                        .text("agent ")
                        .quoted(session.display_label()),
                );
            }
        }
        self.tab_relaunched(tab_id);
        self.providers.insert(tab_id.clone(), client);
        LaunchedProviderInsert::Kept
    }

    pub(crate) fn process_agent_launch_ready(
        &mut self,
        data: AgentLaunchReadyData,
    ) -> (AgentLaunchReadyOutcome, Option<ResolvedFinal>) {
        // Released when this returns: the session is registered by then, or
        // the client (and its process) was dropped.
        let AgentLaunchReadyData {
            mut request,
            client,
            spawn_ticket: _spawn_ticket,
            held_back,
        } = data;
        self.tracked_launch_ready(&mut request);
        let session = request.session.clone();
        let pty_size = request.pty_size;
        // Runtime PTY/provider state is keyed by tab id (the slot tab id for the
        // session-slot tab), so an extra tab tracks under its own key.
        let tab_id = request.tab_id.clone();
        let wants_fullscreen = request.wants_fullscreen;
        let status_quiet = request.status_quiet;
        self.clear_in_flight(&InFlightKey::AgentLaunch(tab_id.clone()));
        // The launch reserved the agents it stops; they are stopped below,
        // before anything can attach again.
        let _launch_reservations = LaunchReservations::of(self, tab_id.as_str());

        if let AgentLaunchKind::Create { status_op_id, .. } = &request.kind {
            let status_op_id = status_op_id.clone();
            let created = self.process_create_launch_ready(request, client, &status_op_id);
            // A create's tab is new, so a committed create kept its launch.
            if matches!(created.0.view, AgentLaunchReadyView::CreateCommitted { .. }) {
                self.say_started_with_global_variables_only(&created.0.session, held_back);
            }
            return created;
        }

        // Non-Create branches share the "drop on missing session" guard.
        if !self.sessions.iter().any(|s| s.id == session.id) {
            logger::info(&format!(
                "dropping launched PTY for missing session {}",
                session.id,
            ));
            return (
                AgentLaunchReadyOutcome {
                    session,
                    tab_id: tab_id.as_str().to_string(),
                    pty_size,
                    detached_session_id: None,
                    wants_fullscreen,
                    status_quiet,
                    view: AgentLaunchReadyView::SessionMissing,
                },
                None,
            );
        }

        // Ghost-launch guard: an extra tab whose row was deleted while its launch
        // was in flight must not resurrect a PTY under a dead tab id. Asked of the
        // live session, since a promotion moves the slot during the launch.
        let is_slot_tab = self.is_slot_tab_of(SessionIdRef::new(&session.id), &tab_id);
        if !is_slot_tab && !self.agent_tabs.contains_key(&tab_id) {
            logger::info(&format!(
                "dropping launched PTY for closed extra tab {tab_id} of session {}",
                session.id,
            ));
            return (
                AgentLaunchReadyOutcome {
                    session,
                    tab_id: tab_id.as_str().to_string(),
                    pty_size,
                    detached_session_id: None,
                    wants_fullscreen,
                    status_quiet,
                    view: AgentLaunchReadyView::SessionMissing,
                },
                None,
            );
        }

        // The insert decides and the bookkeeping follows it: a launch that did
        // not take the tab must not speak for, detach for, or arm a fallback for
        // a child it dropped. Only "a live process is in the tab" holds either way.
        let inserted = self.insert_launched_provider(&tab_id, client);
        let detached = inserted
            .kept()
            .then(|| self.detach_conflicting_worktree_session(&session))
            .flatten();
        if inserted.kept() {
            self.say_started_with_global_variables_only(&session, held_back);
            self.pin_launched_provider_if_different(&session, &tab_id, &request.provider);
            self.record_launched_drop_paste(&tab_id, &request.provider, &request.provider_config);
            // A tracked reopen that fails shows its card; only an untracked
            // resume falls back to a fresh start by itself.
            if request.resume && !request.plan.start.is_tracked() {
                self.note_resume_launch(&tab_id);
            }
        }
        // Every tab that comes up returns after a restart or a crash. The
        // agent's own intent follows its first tab only, as an older dux reads it.
        self.mark_tab_desired_running(&tab_id, crate::model::DesiredRunning::Running);
        if is_slot_tab {
            self.mark_session_desired_running(&session.id, crate::model::DesiredRunning::Running);
        }
        // Status is an any-tab rollup: any tab coming up makes the agent active,
        // matching liveness, attention and the exit path's last-tab rule.
        if self.mark_session_status(&session.id, SessionStatus::Active) {
            self.update_pr_sync_sessions();
        }
        // Record the provider that actually launched, so directory-scoped resume
        // state is right even when an extra tab ran a different provider. A
        // dropped client records nothing: the survivor's provider is in the tab.
        if inserted.kept() {
            self.mark_session_provider_started(&session.id, &request.provider);
        }

        let view = Self::launch_ready_view(&session.id, request.kind);
        (
            AgentLaunchReadyOutcome {
                session,
                tab_id: tab_id.as_str().to_string(),
                pty_size,
                detached_session_id: detached.map(|d| d.id),
                wants_fullscreen,
                status_quiet,
                view,
            },
            None,
        )
    }

    /// Tell the person why agent `session`, whose launch the engine kept,
    /// started with the global environment variables only, when `held_back`
    /// says they were.
    fn say_started_with_global_variables_only(
        &self,
        session: &AgentSession,
        held_back: Option<crate::prose::Prose>,
    ) {
        if let Some(why) = held_back {
            self.post_status(crate::engine::StatusUpdate::warning(
                crate::prose::Prose::new()
                    .text("Agent ")
                    .quoted(session.display_label())
                    .text(" started with the global environment variables only. ")
                    .then(why),
            ));
        }
    }

    fn pin_launched_provider_if_different(
        &mut self,
        session: &AgentSession,
        tab_id: &TabId,
        launched: &crate::model::ProviderKind,
    ) {
        // The live agent, not the launch's snapshot: a retarget may have landed
        // while the launch was in flight.
        let configured = if self.is_slot_tab_of(SessionIdRef::new(&session.id), tab_id) {
            self.session_by_id(&session.id).map(|live| &live.provider)
        } else {
            self.agent_tabs.get(tab_id).map(|t| &t.provider)
        };
        if configured.is_some_and(|configured| configured != launched) {
            self.running_provider_pins
                .insert(tab_id.clone(), launched.clone());
        }
    }

    fn launch_ready_view(session_id: &str, kind: AgentLaunchKind) -> AgentLaunchReadyView {
        match kind {
            AgentLaunchKind::Reconnect { status_message }
            | AgentLaunchKind::ForceReconnect { status_message }
            | AgentLaunchKind::Tab { status_message, .. } => {
                AgentLaunchReadyView::Reconnect { status_message }
            }
            AgentLaunchKind::ResumeFallback { status_message } => {
                AgentLaunchReadyView::ResumeFallback {
                    session_id: session_id.to_string(),
                    status_message,
                }
            }
            AgentLaunchKind::StartupAutoReopen => AgentLaunchReadyView::StartupAutoReopen,
            AgentLaunchKind::Create { .. } => unreachable!("create launch handled above"),
        }
    }

    /// The create half of [`Self::process_agent_launch_ready`]: commit the new
    /// agent's rows, take over its tab and resolve the create op, or take back
    /// what the launch made when its project is gone or its rows cannot be written.
    fn process_create_launch_ready(
        &mut self,
        request: crate::worker::AgentLaunchRequest,
        client: crate::pty::PtyClient,
        status_op_id: &str,
    ) -> (AgentLaunchReadyOutcome, Option<ResolvedFinal>) {
        let session = request.session.clone();
        let pty_size = request.pty_size;
        let tab_id = request.tab_id.clone();
        let wants_fullscreen = request.wants_fullscreen;
        let status_quiet = request.status_quiet;
        self.clear_in_flight(&InFlightKey::CreateAgent);
        // The create keeps its folder held until this returns, after the agent's
        // row is written: a removal finds the hold or the row, never neither.
        let _create_hold = self.note_create_finished_holding(status_op_id);
        // A create that outlasted its project's deletion lands for a project that
        // no longer exists: commit nothing, stop the process, take back what the
        // launch made.
        if let Some(project_id) = session.project_id()
            && !self.projects.iter().any(|project| project.id == project_id)
        {
            return self.take_back_create_for_gone_project(&request, client, status_op_id);
        }
        // A new agent's session row, its first tab's row and the pointer between
        // them land in one transaction; a missing slot tab leaves a PTY address
        // nothing resolves.
        let birth_identity = match &request.kind {
            AgentLaunchKind::Create { birth_identity, .. } => birth_identity.as_deref(),
            _ => None,
        };
        if let Err(err) = self
            .session_store
            .create_session_with_birth(&session, birth_identity)
        {
            return self.create_persist_failed(&request, status_op_id, &err);
        }
        self.refresh_branch_history(&session.id);
        self.mark_tab_desired_running(&tab_id, crate::model::DesiredRunning::Running);
        // The new agent's conversation is recorded with its tab, and its launch
        // is known before any of its reports is read.
        let record_not_saved = self.begin_created_agents_launch(&request);
        // The insert decides first, and everything that speaks for the launched
        // process is gated on it joining the tab; see the non-create path. A
        // create's tab is new, so its client is never the latecomer.
        let inserted = self.insert_launched_provider(&tab_id, client);
        let detached = inserted
            .kept()
            .then(|| self.detach_conflicting_worktree_session(&session))
            .flatten();
        if inserted.kept() {
            self.record_launched_drop_paste(&tab_id, &request.provider, &request.provider_config);
        }
        self.list_created_agent_first(session.clone());
        // Correlate the create op with its session so a REST handler resolves the
        // exact session without a racy set-difference scan.
        self.record_created_session(status_op_id.to_string(), session.id.clone());
        self.mark_session_provider_started(&session.id, &session.provider);
        // Classify a new standalone agent's folder now, so its changes panel, its
        // mutation gate and its upload seed know the truth from the first frame.
        self.spawn_folder_repo_probe(&session.id);
        self.spawn_checkout_repository_read(&session.id);
        if inserted.kept() && request.resume && !request.plan.start.is_tracked() {
            self.note_resume_launch(&tab_id);
        }
        self.update_branch_sync_sessions();
        // The new agent joins the pull-request plan now: its status is born
        // Active, so no launch status-change rebuild would enrol it, and it can
        // open a pull request long before an unrelated rebuild did.
        self.update_pr_sync_sessions();

        // Extract Create-kind payload for the view outcome.
        let AgentLaunchKind::Create {
            mut status_message,
            mut status_warns,
            mut status_notes,
            pull_request_pin,
            startup_result,
            ..
        } = request.kind
        else {
            unreachable!("matched AgentLaunchKind::Create above")
        };
        if let Some(told) = record_not_saved {
            status_warns = true;
            add_to_create_final(&mut status_message, &mut status_notes, told);
        }
        // A fresh copy of a pull request is pinned to it now that its row exists.
        // A pin that cannot be written is logged, told in the create's final, and
        // leaves the agent committed; the user can attach it by hand.
        if let Some(pin) = pull_request_pin {
            let told = match self.link_created_pull_request(&session.id, &pin) {
                Ok(told) => told,
                Err(told) => {
                    status_warns = true;
                    told
                }
            };
            add_to_create_final(&mut status_message, &mut status_notes, told);
        } else {
            // An agent created on an existing branch may already have a pull
            // request, so ask once now; a pinned copy was resolved moments ago.
            self.spawn_pr_check_for_session(&session.id, crate::engine::PR_CHECK_MIN_INTERVAL);
        }
        let startup_failed = startup_result.and_then(|r| r.ended().err());

        // Resolve the shared create op engine-side so both surfaces replace the
        // create busy with the SAME final (success line or startup-failure).
        let create_outcome = match &startup_failed {
            Some(failed) => CreateLaunchOutcome::StartupFailed {
                branch_name: session.display_label(),
                error: failed.said.clone(),
                log_kept: failed.log_kept,
                notes: status_notes.map(|notes| *notes),
            },
            None => CreateLaunchOutcome::Committed {
                status_message: status_message.clone(),
                quiet_on: status_quiet,
                warns: status_warns,
            },
        };
        let create_final = self.resolve_create_op(status_op_id, &create_outcome);

        (
            AgentLaunchReadyOutcome {
                session,
                tab_id: tab_id.as_str().to_string(),
                pty_size,
                detached_session_id: detached.map(|d| d.id),
                wants_fullscreen,
                status_quiet,
                view: AgentLaunchReadyView::CreateCommitted {
                    status_message,
                    startup_result_error: startup_failed.map(|failed| failed.said),
                },
            },
            create_final,
        )
    }

    /// Pin a fresh copy of a pull request to the agent's new row. Answers the
    /// sentence the create's final adds: `Ok` when linked, `Err` (logged, and a
    /// warning in the final) when the pin could not be written.
    fn link_created_pull_request(
        &mut self,
        session_id: &str,
        pin: &crate::worker::PullRequestPin,
    ) -> Result<StatusText, StatusText> {
        let pr = format!("#{}", pin.number);
        let reason = match self.apply_pr_attach(
            session_id,
            &pin.host,
            &pin.owner_repo,
            pin.number,
            &pin.title,
            &pin.state,
            "",
        ) {
            Ok(crate::engine::PrAttachMade::Saved(_)) => {
                return Ok(crate::status_text!["It is linked to PR ", n(pr), "."]);
            }
            Ok(
                crate::engine::PrAttachMade::Held(err) | crate::engine::PrAttachMade::NotSaved(err),
            ) => format!("{err:#}"),
            Err(err) => format!("{err:#}"),
        };
        logger::error(&format!(
            "could not pin agent {} to PR #{} of {}: {reason}",
            session_id, pin.number, pin.owner_repo
        ));
        Err(crate::status_text![
            "dux could not link it to PR ",
            n(pr),
            format!(
                ": {}. Attach the pull request to the agent by hand.",
                reason.trim_end_matches('.')
            )
        ])
    }

    /// A create whose session rows could not be written: the op fails with the
    /// store's error, which the view reports too.
    fn create_persist_failed(
        &mut self,
        request: &crate::worker::AgentLaunchRequest,
        status_op_id: &str,
        err: &anyhow::Error,
    ) -> (AgentLaunchReadyOutcome, Option<ResolvedFinal>) {
        let session = request.session.clone();
        logger::error(&format!(
            "session store upsert failed for {}: {err:#}",
            session.id,
        ));
        // Only what this create made is named: a working copy or a branch
        // that was there before is not something it leaves behind.
        let owns_worktree = matches!(
            request.kind,
            AgentLaunchKind::Create {
                owns_worktree: true,
                ..
            }
        );
        let managed = session.workspace.as_managed();
        let left_folder = managed.filter(|_| owns_worktree).map(|managed| {
            crate::home_path::shorten_home(std::path::Path::new(&managed.worktree_path))
        });
        let left_branch = managed
            .filter(|managed| managed.branch_provenance.dux_may_delete_branch())
            .map(|managed| managed.branch_name.clone());
        let create_final = self.resolve_create_op(
            status_op_id,
            &CreateLaunchOutcome::PersistFailed {
                error: format!("{err:#}"),
                attempted_name: Some(session.display_label()),
                left_folder,
                left_branch,
                persons_worktree: session
                    .workspace
                    .persons_worktree()
                    .map(std::path::PathBuf::from),
            },
        );
        (
            AgentLaunchReadyOutcome {
                session,
                tab_id: request.tab_id.as_str().to_string(),
                pty_size: request.pty_size,
                detached_session_id: None,
                wants_fullscreen: request.wants_fullscreen,
                status_quiet: request.status_quiet,
                view: AgentLaunchReadyView::CreatePersistFailed {
                    error: format!("{err:#}"),
                },
            },
            create_final,
        )
    }

    /// A create that outlasted its project's deletion: nothing is committed,
    /// the process is stopped and what this launch made is taken back.
    fn take_back_create_for_gone_project(
        &mut self,
        request: &crate::worker::AgentLaunchRequest,
        client: crate::pty::PtyClient,
        status_op_id: &str,
    ) -> (AgentLaunchReadyOutcome, Option<ResolvedFinal>) {
        let session = request.session.clone();
        let tab_id = &request.tab_id;
        let pty_size = request.pty_size;
        let wants_fullscreen = request.wants_fullscreen;
        let status_quiet = request.status_quiet;
        let AgentLaunchKind::Create {
            repo_path,
            owns_worktree,
            ..
        } = &request.kind
        else {
            unreachable!("matched AgentLaunchKind::Create above")
        };
        let message = self.stop_create_for_deleted_project(
            &session,
            tab_id,
            client,
            repo_path,
            if *owns_worktree {
                crate::agent_job::WorktreeOwnership::CreatedByThisJob
            } else {
                crate::agent_job::WorktreeOwnership::Preexisting
            },
        );
        let create_final = self.resolve_create_op(
            status_op_id,
            &CreateLaunchOutcome::Failed {
                message: message.clone(),
                attempted_name: Some(session.display_label()),
            },
        );
        (
            AgentLaunchReadyOutcome {
                session,
                tab_id: tab_id.as_str().to_string(),
                pty_size,
                detached_session_id: None,
                wants_fullscreen,
                status_quiet,
                view: AgentLaunchReadyView::CreatePersistFailed {
                    error: message.to_string(),
                },
            },
            create_final,
        )
    }

    pub(crate) fn process_project_persistence_completed(
        &mut self,
        action: ProjectPersistenceAction,
        result: Result<(), String>,
        status_op_id: Option<String>,
    ) -> ProjectPersistenceOutcome {
        self.project_writes_in_flight = self.project_writes_in_flight.saturating_sub(1);
        self.late_config_saves
            .project_save_answered(super::late_config_save::action_project_id(&action));
        if let Err(error) = result {
            // No surface saves a failed change to config.toml.
            self.start_reload_held_for_project_writes();
            return ProjectPersistenceOutcome {
                action,
                view: ProjectPersistenceView::PersistenceFailed { error },
                status_op_id,
            };
        }

        // The surface saves the change to config.toml next, which starts a
        // reload held for project writes.
        let view = self.apply_persisted_project_action(&action);

        ProjectPersistenceOutcome {
            action,
            view,
            status_op_id,
        }
    }

    /// Mirror a saved project change in memory and answer the view that reports
    /// it.
    fn apply_persisted_project_action(
        &mut self,
        action: &ProjectPersistenceAction,
    ) -> ProjectPersistenceView {
        match action {
            ProjectPersistenceAction::Add {
                project,
                status_message,
            } => {
                let project_id = project.id.clone();
                self.projects.push(Project::clone(project));
                self.forget_repository_of(&project_id);
                ProjectPersistenceView::Added {
                    project_id,
                    status_message: status_message.clone(),
                }
            }
            ProjectPersistenceAction::Remove {
                project_id,
                project_name,
            } => {
                // A removed project takes its terminals with it, or they would be
                // orphaned with no sidebar row and no owner to route through.
                self.remove_project_from_runtime(project_id);
                ProjectPersistenceView::Removed {
                    project_name: project_name.clone(),
                }
            }
            ProjectPersistenceAction::Delete {
                project_id,
                project_name,
            } => {
                self.remove_project_from_runtime(project_id);
                ProjectPersistenceView::Deleted {
                    project_name: project_name.clone(),
                }
            }
            ProjectPersistenceAction::UpdateDefaultProvider {
                project_id,
                project_name,
                provider,
                global_default,
            } => {
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == *project_id) {
                    project.explicit_default_provider.clone_from(provider);
                }
                self.refresh_project_defaults();
                self.sync_missing_provider_warning();
                ProjectPersistenceView::DefaultProviderUpdated {
                    project_name: project_name.clone(),
                    provider: provider.clone(),
                    global_default: global_default.clone(),
                }
            }
            ProjectPersistenceAction::UpdateAutoReopen {
                project_id,
                project_name,
                auto_reopen_agents,
            } => {
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == *project_id) {
                    project.auto_reopen_agents = *auto_reopen_agents;
                }
                ProjectPersistenceView::AutoReopenUpdated {
                    project_name: project_name.clone(),
                    auto_reopen_agents: *auto_reopen_agents,
                }
            }
            ProjectPersistenceAction::UpdateStartupCommand {
                project_id,
                project_name,
                startup_command,
            } => {
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == *project_id) {
                    project.startup_command.clone_from(startup_command);
                }
                ProjectPersistenceView::StartupCommandUpdated {
                    project_name: project_name.clone(),
                    startup_command: startup_command.clone(),
                }
            }
            ProjectPersistenceAction::ChangeEnv {
                project_id,
                project_name,
                changes,
            } => {
                self.apply_env_changes(project_id, changes);
                ProjectPersistenceView::EnvUpdated {
                    project_name: project_name.clone(),
                    changes: changes.clone(),
                }
            }
        }
    }

    /// Set (`Some`) or remove (`None`) each saved variable `changes` names of a
    /// project in memory. Completions arrive in the order the saves ran, so
    /// applying each change keeps memory what was saved.
    fn apply_env_changes(
        &mut self,
        project_id: &str,
        changes: &std::collections::BTreeMap<String, Option<String>>,
    ) {
        if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
            crate::storage::apply_env_changes(&mut project.env, changes);
        }
    }

    /// Clear every runtime map entry for all of a session's tabs, the slot tab
    /// and extras alike; the `agent_tabs` records stay. Clearing one slot tab uses
    /// [`Engine::clear_tab_runtime`], so the extra tabs keep running.
    fn clear_session_tab_runtime(&mut self, session_id: &str) {
        for tab_id in self.tab_ids_for_session(session_id) {
            self.clear_tab_runtime(&tab_id);
        }
    }

    /// Remember what a tab launched with, so the spine answers for that tab after
    /// the config changed or its `[providers.<name>]` block was renamed or
    /// removed. Both halves come from the config the launch used.
    fn record_launched_drop_paste(
        &mut self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        provider_config: &crate::config::ProviderCommandConfig,
    ) {
        self.launched_drop_paste.insert(
            tab_id.to_owned(),
            crate::engine::LaunchedDropPaste {
                provider: provider.as_str().to_string(),
                form: provider_config.resolved_web_dragdrop_paste(),
                command_name: provider_config.command_file_name(),
            },
        );
        // A reload that removed the provider while this launch was in flight found
        // no live tab to retire, so the launch retires itself here.
        let retired = !self
            .config
            .providers
            .commands
            .contains_key(provider.as_str());
        if retired {
            self.running_provider_pins
                .entry(tab_id.to_owned())
                .or_insert_with(|| provider.clone());
        }
        self.pinned_provider_configs.insert(
            tab_id.to_owned(),
            crate::engine::PinnedProviderConfig {
                config: provider_config.clone(),
                retired,
            },
        );
    }

    /// Clear every runtime map keyed by one tab id; the body is the list. PTY
    /// maps take the id's raw string.
    pub fn clear_tab_runtime(&mut self, tab_id: &TabIdRef) {
        self.providers.remove(tab_id);
        self.running_provider_pins.remove(tab_id);
        self.pinned_provider_configs.remove(tab_id);
        self.launched_drop_paste.remove(tab_id);
        self.resume_fallback_candidates.remove(tab_id);
        self.resumed_tab_runs.remove(tab_id);
        self.pty_activity.remove(tab_id.as_str());
        self.pty_input.remove(tab_id.as_str());
        self.pty_pointer.remove(tab_id.as_str());
        self.pty_used.remove(tab_id.as_str());
        // Attention/progress state goes with the tab so a detach, relaunch or
        // delete cannot leave a stale flag or a stuck "working" override.
        self.needs_attention.remove(tab_id);
        self.reported_tabs.remove(tab_id);
        self.pty_progress.remove(tab_id);
        self.agent_viewed.remove(tab_id);
        // Every other caller is a deliberate end; the non-zero-exit prune records
        // its verdict after this call, so a clean slate here is safe.
        self.failed_tab_runs.remove(tab_id);
        self.forget_tracked_launch(tab_id);
        self.clear_in_flight(&InFlightKey::AgentLaunch(tab_id.to_owned()));
    }

    /// Drop the activity and input entries for a companion terminal being torn
    /// down, so a recycled `term-N` id cannot inherit stale activity. The
    /// terminal analogue of [`Engine::clear_tab_runtime`].
    pub fn clear_terminal_runtime(&mut self, terminal_id: &str) {
        self.forget_terminal_activity(terminal_id);
        self.terminal_rows.leave(terminal_id);
    }

    /// [`Engine::clear_terminal_runtime`] for a terminal that stays a tab of its
    /// row while it closes.
    pub(crate) fn forget_terminal_activity(&mut self, terminal_id: &str) {
        self.pty_activity.remove(terminal_id);
        self.terminal_activity_at.remove(terminal_id);
        self.pty_input.remove(terminal_id);
        self.pty_pointer.remove(terminal_id);
        self.pty_used.remove(terminal_id);
    }

    /// Engine half of the session-deletion cascade: remove the session from the
    /// store, providers, runtime maps and sessions vector. `Ok(None)` when it was
    /// already gone; engine cleanup finishes before the caller's view cleanup.
    ///
    /// # Errors
    ///
    /// A store failure leaves in-memory state as it was.
    pub fn finish_delete_session(
        &mut self,
        session_id: &str,
    ) -> anyhow::Result<Option<FinishDeleteSessionOutcome>> {
        let _quiet = crate::folder_wait::ask_nothing();
        if !self.sessions.iter().any(|s| s.id == session_id) {
            self.settle_held_folder_removal(session_id, super::folder_removal::RecordFate::Kept);
            return Ok(None);
        }
        // Persist the deletion first, so a DB failure leaves in-memory state
        // untouched and the session visible. A folder dux created that goes with
        // the agent is written down in the same transaction.
        let folder = self.held_folder_removal_row(session_id);
        let kept_folder = self.kept_created_folder(session_id);
        if let Err(err) = self
            .session_store
            .delete_session_with_folder_removal(session_id, folder.as_ref())
        {
            self.settle_held_folder_removal(session_id, super::folder_removal::RecordFate::Kept);
            return Err(err);
        }
        let outcome = self.finish_delete_session_memory(session_id);
        self.settle_held_folder_removal(session_id, super::folder_removal::RecordFate::Gone);
        if let Some((path, mark)) = kept_folder {
            self.let_go_of_created_folder(path, mark);
        }
        Ok(outcome)
    }

    /// The in-memory half of a session deletion: tear down every tab's runtime,
    /// drop the session, terminal and extra-tab records, and refresh derived
    /// state. Infallible; `Command::RemoveProject` calls it after deleting its rows.
    pub(crate) fn finish_delete_session_memory(
        &mut self,
        session_id: &str,
    ) -> Option<FinishDeleteSessionOutcome> {
        let session = self.sessions.iter().find(|s| s.id == session_id).cloned()?;
        // Its tabs and terminals a person closed go with it now, not after their wait.
        self.force_stop_closing_of(session_id);
        self.stop_agent_restarts(
            session_id,
            crate::engine::lifecycle::RestartsStop::AgentDeleted,
        );
        // The session is being removed now, so drop any "closing" marker set when
        // its delete began.
        self.closing_sessions.remove(session_id);
        let project = session.project_id().and_then(|project_id| {
            self.projects
                .iter()
                .find(|project| project.id == project_id)
                .cloned()
        });
        // Which agents SHARE this worktree: identity, not occupancy. Whether
        // anything lives in it is decided by the occupancy rule before removal,
        // which keeps the worktree and names what.
        let other_sessions_on_worktree = self.sessions.iter().any(|s| {
            s.id != session.id
                && crate::project_browser::same_directory(s.directory(), session.directory())
        });

        // Startup-command logs are keyed by project id, and only a managed agent
        // can have run one. A standalone agent has no project and no logs; an
        // empty project id would point the delete at the shared log root.
        if let Some(project_id) = session.project_id() {
            crate::startup::spawn_delete_startup_command_logs(
                self.paths.clone(),
                project_id.to_string(),
                session.id.clone(),
            );
        }

        // A program no delete stopped first (a project removed keeping its
        // worktrees, a cascade member whose delete was refused) is stopped here.
        let live_tabs: Vec<TabId> = self
            .tab_ids_for_session(&session.id)
            .into_iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .collect();
        let has_terminals = self
            .companion_terminals
            .values()
            .any(|terminal| terminal.owner.closed_by_session_delete(&session.id));
        if !live_tabs.is_empty() || has_terminals {
            self.stop_session_programs(&session, &live_tabs);
        }
        // Tear down the runtime maps for every tab, then drop the session, its
        // companion terminals and extra-tab records.
        self.clear_session_tab_runtime(&session.id);
        for tab_id in self.tab_ids_for_session(&session.id) {
            self.forget_gone_tab(&tab_id);
        }
        // The terminal rows after this agent keep their place under the agent
        // above it.
        let above = self
            .sessions
            .iter()
            .take_while(|candidate| candidate.id != session.id)
            .last()
            .map(|candidate| candidate.id.clone());
        self.terminal_rows.agent_gone(&session.id, above.as_deref());
        self.sessions.retain(|candidate| candidate.id != session.id);
        let removed_terminals: Vec<String> = self
            .companion_terminals
            .iter()
            .filter(|(_, t)| t.owner.closed_by_session_delete(&session.id))
            .map(|(id, _)| id.clone())
            .collect();
        for terminal_id in &removed_terminals {
            self.companion_terminals.remove(terminal_id);
            self.clear_terminal_runtime(terminal_id);
        }
        self.agent_tabs.retain(|_, t| t.session_id != session.id);
        self.sync_missing_provider_warning();
        self.forget_notices_of_gone_tabs();
        // Drop the PR runtime state with the session: an in-flight check's late
        // result is guarded at `PrStatusReady`, and the store rows go with the
        // session. The attached row goes too, or it would ghost-gate a reused id.
        self.agent_prs.remove(&session.id);
        self.pr_own_repos.remove(&session.id);
        self.checkout_repos.remove(&session.id);
        self.branch_histories.remove(&session.id);
        self.pr_revision.remove(&session.id);
        self.pr_last_checked.remove(&session.id);
        self.pr_sync.forget_answers(&session.id);
        // The folder-repository verdict goes with the session. A verdict arriving
        // later is dropped by the `FolderRepoStatusReady` handler's own
        // still-exists check; this clears the one already stored.
        self.folder_repo_statuses.remove(&session.id);
        self.folder_looks.forget(&session.id);
        // And where its folder led, unless another agent writes it the same way.
        self.forget_real_folder_of(&session);
        // So does the changed-files failure streak: an agent that is gone owes
        // no withdrawal of a warning about a repository nobody is watching.
        self.changed_files_failures.forget(&session.id);
        // And branch sync's answer about its worktree's checkout, and whether its worktree was
        // found replaced or its record unread, which a later agent reusing the id must not
        // inherit.
        self.no_branch_checked_out.remove(&session.id);
        self.replaced_worktrees.remove(&session.id);
        self.unread_worktrees.remove(&session.id);
        // The detach state goes with the session too, so a later session that
        // reuses the id does not inherit a detach it never asked for.
        self.pr_prefs.remove(&session.id);
        self.pr_unsaved.remove(&session.id);
        self.pr_branch_asks.remove(&session.id);
        self.pr_branch_checks_owed.remove(&session.id);
        // Re-derive the PR-sync plan from the surviving sessions, or the poller
        // keeps asking GitHub about a pull request nothing on either surface can show.
        self.update_pr_sync_sessions();
        self.update_branch_sync_sessions();

        // A standalone agent belongs to no project, so "does its project still
        // have agents" is not a question about it; answering `false` would say a
        // project emptied out when none was involved.
        let project_still_has_sessions = session.project_id().is_some_and(|project_id| {
            self.sessions
                .iter()
                .any(|candidate| candidate.project_id() == Some(project_id))
        });

        Some(FinishDeleteSessionOutcome {
            session,
            project,
            other_sessions_on_worktree,
            project_still_has_sessions,
        })
    }

    /// What the delete dialog needs to ask git about this agent's branch, or
    /// `None` for a standalone agent or an orphaned session with no repository.
    /// Both surfaces ask here because the answer comes from session and project.
    pub fn branch_delete_inputs(&self, session_id: &str) -> Option<BranchDeleteInputs> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let managed = session.workspace.as_managed()?;
        let project = self
            .projects
            .iter()
            .find(|project| project.id == managed.project_id)?;
        Some(BranchDeleteInputs {
            project_path: project.path.clone(),
            branch_name: managed.branch_name.clone(),
            initial_branch: managed.initial_branch.clone(),
            branch_provenance: managed.branch_provenance,
            worktree_path: managed.worktree_path.clone(),
            created_at: session.created_at,
            history: self.branch_history_for(&session.id, managed),
            protected: self.protected_branches(managed),
            session_id: session.id.clone(),
            check: Some(self.folder_check(session)),
            worktree_gone: matches!(
                self.made_worktree_now(session),
                super::MadeWorktreeNow::Gone | super::MadeWorktreeNow::Replaced(_)
            ),
        })
    }

    /// What a delete of project `project_id` needs to plan the branches of
    /// each of its agents in a worktree dux made as the delete itself plans
    /// them: an agent whose own delete is under way by its answers, any other
    /// by provenance, as no dialog asks; and the branches that every worktree
    /// removal waiting or running may delete, of any project's agent or of
    /// the worktree manager, which the project delete leaves to them and
    /// which [`crate::branch_history::project_lost_commits`] keeps to the
    /// project's repository; with them the branches every other deletion dux
    /// admitted and has not ended may delete, from the registry
    /// [`crate::worktree_ops::WorktreeOps::admit_branch_delete`] keeps; and the
    /// deletions under way that have not yet named the branches they remove,
    /// in whose repository no count is certain. Read from memory only; the
    /// plans are made off this thread, from the agents' recorded branches, by
    /// [`crate::branch_history::project_lost_commits`], which asks git which
    /// deletions are in the project's repository.
    pub fn project_delete_branches(
        &self,
        project_id: &str,
    ) -> crate::branch_history::ProjectDeleteBranches {
        use crate::branch_history::PlanSource;
        let parked = self.pending_group_removals.iter().map(|group| {
            crate::branch_history::Leaving::of_plan(
                &group.removal.project_path,
                &group.removal.branches,
            )
        });
        let running = self
            .removal_coordination
            .running_in_project
            .values()
            .map(|running| running.leaving.clone());
        let (admitted, admitted_undecided) = self.removal_coordination.ops.branch_deletes();
        let mut leaving: Vec<_> = parked.chain(running).chain(admitted).collect();
        // In one order whatever order the removals are kept in, so the same
        // removals make the same question.
        leaving.sort();
        let agents = self
            .sessions
            .iter()
            .filter(|session| {
                session.project_id() == Some(project_id)
                    && !self.pending_deletions.contains(&session.id)
            })
            .filter_map(|session| {
                let managed = session.workspace.as_managed()?;
                let planned =
                    |request: crate::branch_history::BranchDeleteRequest| PlanSource::Planned {
                        managed: managed.clone(),
                        created_at: session.created_at,
                        protected: self.protected_branches(managed),
                        request,
                    };
                let plan =
                    if let Some(look) = self.removal_coordination.mount_checks.get(&session.id) {
                        planned(look.branches().clone())
                    } else if self.delete_is_under_way(&session.id) {
                        self.pending_group_removals
                            .iter()
                            .find(|group| group.removal.session_id == session.id)
                            .map_or(PlanSource::Unseen, |group| {
                                PlanSource::Made(group.removal.branches.clone())
                            })
                    } else {
                        planned(crate::branch_history::BranchDeleteRequest::unasked())
                    };
                Some(crate::branch_history::AgentDeleteBranches {
                    session_id: session.id.clone(),
                    agent: session.display_label(),
                    worktree: managed.worktree_path.clone(),
                    plan,
                })
            })
            .collect();
        let mut undecided: Vec<crate::branch_history::Undecided> = self
            .undecided_deletes_elsewhere(project_id)
            .into_iter()
            .map(|checkout| crate::branch_history::Undecided {
                repo: checkout,
                deciding: crate::branch_history::Deciding::Delete,
            })
            .chain(admitted_undecided)
            .collect();
        undecided.sort();
        undecided.dedup();
        crate::branch_history::ProjectDeleteBranches {
            db_path: self.paths.sessions_db_path.clone(),
            agents,
            leaving,
            undecided,
        }
    }

    /// What a look at git about a delete of `project_id` is asked about: each
    /// of its agents with its folder, and [`Self::project_delete_branches`]
    /// but for the deletions and creates in a repository dux learned lately
    /// is not the project's. [`crate::known_repositories`] learns, off this
    /// thread, which repository the project's checkout is of, and each
    /// checkout other than it that has such a deletion or create. Both
    /// surfaces ask git again when it changes. Read from memory only.
    pub fn project_delete_question(
        &self,
        project_id: &str,
    ) -> crate::branch_history::ProjectDeleteQuestion {
        let mut branches = self.project_delete_branches(project_id);
        let checkout = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| std::path::Path::new(&project.path));
        let elsewhere = |repo: &std::path::Path| {
            checkout.is_some_and(|checkout| {
                if repo.components().eq(checkout.components()) {
                    return false;
                }
                crate::known_repositories::learn(checkout);
                crate::known_repositories::learn(repo);
                crate::known_repositories::known_apart(checkout, repo)
            })
        };
        branches.leaving.retain(|leaving| !elsewhere(&leaving.repo));
        branches
            .undecided
            .retain(|undecided| !elsewhere(&undecided.repo));
        crate::branch_history::ProjectDeleteQuestion {
            folders: self
                .sessions
                .iter()
                .filter(|session| session.project_id() == Some(project_id))
                .map(|session| (session.id.clone(), session.directory().to_string()))
                .collect(),
            branches,
        }
    }

    /// Record branches a delete dialog's offer found in the agent's HEAD reflog
    /// that its list did not have yet, so the delete decides over them too.
    pub fn record_offered_branches(
        &mut self,
        session_id: &str,
        names: &[crate::branch_history::SeenBranch],
    ) {
        if names.is_empty() || !self.sessions.iter().any(|s| s.id == session_id) {
            return;
        }
        if let Err(err) = self.session_store.record_branches_seen(session_id, names) {
            logger::error(&format!(
                "could not record the branches agent {session_id} was on: {err:#}"
            ));
        }
        self.refresh_branch_history(session_id);
    }

    /// Ask every program agent `session` runs to stop, as a delete that keeps
    /// its directory does: each live tab in `live_tabs` and each terminal of it.
    fn stop_session_programs(&mut self, session: &AgentSession, live_tabs: &[TabId]) {
        for id in live_tabs {
            let owner = self.terminating_owner_for_tab(&session.id, id.as_ref_id());
            self.begin_close_provider(id, session.display_label(), Some(owner));
        }
        self.begin_close_session_terminals(&session.id);
        // The record of what it started is retired, keeping its kind: the
        // processes of an agent whose folder dux never removes are never
        // ended by any removal.
        if !session.workspace.removal_ends_its_processes() {
            self.process_registry.mark_standalone(&session.id);
        }
        // A startup command still running is a process dux started for this
        // agent: forgetting the agent ends it too, whether the worktree goes.
        let _ = self.process_registry.forget_agent(&session.id);
    }

    fn begin_session_tab_shutdown(
        &mut self,
        session: &AgentSession,
        worktree_removal: Option<super::DeferredWorktreeRemoval>,
    ) {
        // Its tabs and terminals a person closed go with it now, not after their wait.
        self.force_stop_closing_of(&session.id);
        let live_tabs: Vec<TabId> = self
            .tab_ids_for_session(&session.id)
            .into_iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .collect();
        let Some(mut removal) = worktree_removal else {
            self.stop_session_programs(session, &live_tabs);
            return;
        };

        // The worktree is going, so everything this agent started must be gone
        // first: each tab, each terminal, a startup command, and whatever they
        // left running. The PTY barrier waits for leaders; the removal ends the rest.
        let mut sessions = self.process_registry.forget_agent(&session.id);
        // PTYs of this agent that were already terminating (a tab closed a moment
        // ago, a detach in its grace), found through the owner each entry
        // recorded, never through the tab table that no longer lists it.
        let mut pending_ids: std::collections::HashSet<String> = self
            .terminating_ptys
            .iter()
            .filter(|entry| {
                entry
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.session_id == session.id)
            })
            .map(|entry| {
                sessions.extend(entry.client.process_session());
                entry.id.clone()
            })
            .collect();
        let mut targets = Vec::new();
        for id in &live_tabs {
            if let Some(process) = self
                .providers
                .get(id.as_ref_id())
                .and_then(super::super::pty::PtyClient::process_session)
            {
                sessions.push(process);
            }
            let owner = self.terminating_owner_for_tab(&session.id, id.as_ref_id());
            if let Some(target) =
                self.move_provider_to_terminating(id, session.display_label(), Some(owner))
            {
                targets.push(target);
                pending_ids.insert(id.as_str().to_string());
            }
        }
        let terminal_ids: Vec<String> = self
            .companion_terminals
            .iter()
            .filter(|(_, terminal)| terminal.owner.closed_by_session_delete(&session.id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in terminal_ids {
            if let Some(process) = self
                .companion_terminals
                .get(&id)
                .and_then(|terminal| terminal.client.process_session())
            {
                sessions.push(process);
            }
            if let Some((_, target)) = self.move_companion_terminal_to_terminating(&id) {
                targets.push(target);
                pending_ids.insert(id);
            }
        }
        removal.processes = self.removal_processes_for(sessions);
        self.record_and_park_removal(&session.display_label(), removal, targets, pending_ids);
    }

    /// The processes a removal must end: the sessions, sorted, and an empty
    /// snapshot slot that [`Self::spawn_removal_snapshot`] fills.
    pub(crate) fn removal_processes_for(
        &self,
        mut sessions: Vec<crate::process_sessions::ProcessSession>,
    ) -> super::RemovalProcesses {
        sessions.sort_by_key(|process| process.sid);
        sessions.dedup();
        super::RemovalProcesses {
            sessions,
            snapshot: std::sync::Arc::new(std::sync::OnceLock::new()),
            grace: self.individual_close_grace(),
        }
    }

    /// Look at what runs in the removal's sessions, then signal `targets`, on a
    /// thread of its own. The order matters: a child that called `setsid` is tied
    /// to the agent only by its parent, and the signal is what makes it exit.
    pub(crate) fn spawn_removal_snapshot(
        &self,
        processes: &super::RemovalProcesses,
        targets: Vec<crate::pty::SignalTargets>,
        agent_id: &str,
    ) {
        let snapshot_slot = std::sync::Arc::clone(&processes.snapshot);
        let snapshot_sessions = processes.sessions.clone();
        let db_path = self.paths.sessions_db_path.clone();
        let row_id = agent_id.to_string();
        let spawned = std::thread::Builder::new()
            .name("worktree-removal-snapshot".to_string())
            .spawn(move || {
                #[cfg(test)]
                removal_snapshot_hooks::delay(&db_path);
                let found = crate::process_sessions::snapshot(&snapshot_sessions);
                for target in &targets {
                    target.terminate();
                }
                let recorded = crate::storage::SessionStore::open_live(&db_path)
                    .and_then(|store| store.set_pending_removal_snapshot(&row_id, &found));
                if let Err(err) = recorded {
                    logger::warn(&format!(
                        "could not record the processes of agent {row_id}'s pending removal: {err:#}"
                    ));
                }
                let _ = snapshot_slot.set(found);
            });
        if let Err(err) = spawned {
            // Without the thread nothing was signalled either; the reaper still
            // force-kills each PTY, and the removal still purges every session it
            // knows. Only `setsid`'d children go unseen.
            logger::warn(&format!(
                "could not start the process snapshot for agent {agent_id}: {err}"
            ));
            let _ = processes.snapshot.set(Vec::new());
        }
    }

    /// Write a removal down, look at its processes and signal `targets` (see
    /// [`Self::spawn_removal_snapshot`]), then park it.
    pub(crate) fn record_and_park_removal(
        &mut self,
        label: &str,
        removal: super::DeferredWorktreeRemoval,
        targets: Vec<crate::pty::SignalTargets>,
        pending_ids: std::collections::HashSet<String>,
    ) {
        // Written down before anything else can go wrong, so a quit or crash from
        // here leaves a removal the next start finishes.
        self.record_pending_removal(label, &removal);
        self.spawn_removal_snapshot(&removal.processes, targets, &removal.session_id);
        self.park_removal(removal, pending_ids);
    }

    /// Dispatch a recorded removal at once when nothing is left to wait for, or
    /// park it on a barrier over `pending_ids` that the reaper dispatches once.
    pub(crate) fn park_removal(
        &mut self,
        removal: super::DeferredWorktreeRemoval,
        pending_ids: std::collections::HashSet<String>,
    ) {
        if pending_ids.is_empty() {
            let _ = self.dispatch_deferred_worktree_removal(removal);
        } else {
            self.pending_group_removals
                .push(super::GroupWorktreeRemoval {
                    pending_ids,
                    removal,
                });
        }
    }

    /// Engine half of the "begin delete" action: the async path spawns the worktree
    /// removal worker, and the inline path lets the App finish the delete itself.
    /// Never returns `Err`; failures route through the worker callback.
    ///
    /// The caller has looked for a mount at or inside the worktree; a surface
    /// goes through [`Self::begin_delete_session_full`], which looks first.
    pub fn begin_delete_session(
        &mut self,
        session_id: &str,
        worktree: WorktreeOnDelete,
        delete_branch: Option<bool>,
    ) -> BeginDeleteSessionOutcome {
        self.begin_delete_session_with(
            session_id,
            worktree,
            &crate::branch_history::BranchDeleteRequest::from_legacy(delete_branch),
        )
    }

    /// The agent's branch list as the delete decides over it, with the birth and
    /// current branches always present even when a store write failed.
    pub(crate) fn branch_history_for(
        &self,
        session_id: &str,
        managed: &crate::model::ManagedWorkspace,
    ) -> Vec<crate::branch_history::BranchHistoryEntry> {
        let history = self
            .session_store
            .load_branch_history(session_id)
            .unwrap_or_else(|err| {
                logger::error(&format!(
                    "could not read the branch history of agent {session_id}: {err:#}"
                ));
                Vec::new()
            });
        crate::branch_history::delete_history(history, managed)
    }

    /// The branches no delete of this agent ever removes: the project's own.
    pub(crate) fn protected_branches(
        &self,
        managed: &crate::model::ManagedWorkspace,
    ) -> Vec<String> {
        let mut protected = Vec::new();
        if crate::branch_history::source_branch_is_protected(managed) {
            protected.push(managed.source_branch.clone());
        }
        if let Some(project) = self.projects.iter().find(|p| p.id == managed.project_id) {
            protected.extend(project.leading_branch.clone());
            protected.push(project.current_branch.clone());
        }
        protected.retain(|name| !name.is_empty());
        protected.sort();
        protected.dedup();
        protected
    }

    /// What a delete of this agent does with its branches, under `request`.
    fn branch_plan_for(
        &self,
        session_id: &str,
        managed: &crate::model::ManagedWorkspace,
        request: &crate::branch_history::BranchDeleteRequest,
    ) -> crate::branch_history::BranchPlan {
        let created_at = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(|s| s.created_at);
        crate::branch_history::plan_branch_removal(
            &managed.branch_name,
            &self.branch_history_for(session_id, managed),
            managed.branch_provenance,
            created_at,
            request,
            &self.protected_branches(managed),
        )
    }

    /// [`Self::begin_delete_session`] with both delete-dialog boxes' answers. The
    /// branch plan is made here, at request time, and carried to the worker.
    pub fn begin_delete_session_with(
        &mut self,
        session_id: &str,
        worktree: WorktreeOnDelete,
        branches: &crate::branch_history::BranchDeleteRequest,
    ) -> BeginDeleteSessionOutcome {
        self.begin_delete_session_after_mount_check(
            session_id,
            worktree,
            branches,
            FolderOnDelete::Unasked,
        )
    }

    /// [`Self::begin_delete_session_with`] with the answer about a standalone
    /// agent's folder: asking to delete a folder dux did not create refuses the
    /// delete; one dux created goes once every process has gone. A delete that
    /// removes the worktree first looks for a mount at or inside it on a worker,
    /// and ends nothing unless there is none.
    pub fn begin_delete_session_full(
        &mut self,
        session_id: &str,
        worktree: WorktreeOnDelete,
        branches: &crate::branch_history::BranchDeleteRequest,
        folder_on_delete: FolderOnDelete,
    ) -> BeginDeleteSessionOutcome {
        let _quiet = crate::folder_wait::ask_nothing();
        self.begin_delete_session_inner(
            session_id,
            worktree,
            branches,
            folder_on_delete,
            super::mount_check::Mounts::Unchecked,
        )
    }

    /// [`Self::begin_delete_session_full`] for a caller that has looked for a
    /// mount at or inside the worktree already.
    pub(crate) fn begin_delete_session_after_mount_check(
        &mut self,
        session_id: &str,
        worktree: WorktreeOnDelete,
        branches: &crate::branch_history::BranchDeleteRequest,
        folder_on_delete: FolderOnDelete,
    ) -> BeginDeleteSessionOutcome {
        self.begin_delete_session_inner(
            session_id,
            worktree,
            branches,
            folder_on_delete,
            super::mount_check::Mounts::Checked,
        )
    }

    fn begin_delete_session_inner(
        &mut self,
        session_id: &str,
        worktree: WorktreeOnDelete,
        branches: &crate::branch_history::BranchDeleteRequest,
        folder_on_delete: FolderOnDelete,
        mounts: super::mount_check::Mounts,
    ) -> BeginDeleteSessionOutcome {
        if self.pending_deletions.contains(session_id)
            || self
                .removal_coordination
                .mount_checks
                .contains_key(session_id)
        {
            return BeginDeleteSessionOutcome::AlreadyInFlight;
        }

        let Some(session) = self.sessions.iter().find(|s| s.id == session_id).cloned() else {
            return BeginDeleteSessionOutcome::NotFound;
        };
        // The explicit wire contract: a worktree-removing delete of a standalone
        // agent is refused rather than silently downgraded.
        if worktree == WorktreeOnDelete::Remove
            && !session.workspace.deletion_may_remove_directory()
        {
            return BeginDeleteSessionOutcome::Refused {
                message: standalone_delete_directory_refusal(
                    &session.display_label(),
                    &session.workspace.folder_removal_right(),
                ),
            };
        }
        if let Some(path) = session.workspace.persons_worktree()
            && asks_to_delete_a_branch(branches)
        {
            return BeginDeleteSessionOutcome::Refused {
                message: external_branch_delete_refusal(
                    &session.display_label(),
                    path,
                    session.branch_name().unwrap_or_default(),
                ),
            };
        }
        let sharing = self.delete_sharing(&session);
        let other_sessions_on_worktree = sharing != WorktreeSharing::Alone;
        let folder_removal =
            match Self::folder_removal_for_delete(&session, folder_on_delete, &sharing) {
                Ok(removal) => removal,
                Err(message) => return BeginDeleteSessionOutcome::Refused { message },
            };
        let folder_on_delete = if folder_removal.is_some() {
            FolderOnDelete::Remove
        } else {
            FolderOnDelete::Keep
        };
        // Refuse while any tab has a launch in flight: it is not yet in
        // `providers`, so the live-tab check cannot see it, and a worktree
        // removal could race the mid-spawn provider. Before any removal branch.
        if self
            .tab_ids_for_session(&session.id)
            .iter()
            .any(|id| self.is_in_flight(&InFlightKey::AgentLaunch(id.clone())))
        {
            return BeginDeleteSessionOutcome::TabLaunching;
        }
        // The project may be absent for an orphaned session. Its record can still
        // be deleted, but without the repository there is no worktree removal, so
        // it takes the inline path and keeps its worktree.
        let project = session.project_id().and_then(|project_id| {
            self.projects
                .iter()
                .find(|project| project.id == project_id)
                .cloned()
        });
        let should_remove_worktree = worktree == WorktreeOnDelete::Remove
            && session.workspace.deletion_may_remove_directory()
            && !other_sessions_on_worktree
            && project.is_some();

        // A mount at or inside the worktree is looked for before anything the agent
        // runs is ended, so a delete that will be refused leaves it as it was.
        if should_remove_worktree
            && mounts == super::mount_check::Mounts::Unchecked
            && let Some(managed) = session.workspace.as_managed()
        {
            return self.begin_mount_check_for_delete(
                &session,
                &managed.worktree_path,
                worktree,
                branches,
                folder_on_delete,
            );
        }

        // Block new tab launches throughout the PTY grace period;
        // `pending_deletions` starts only when the removal worker is dispatched.
        if should_remove_worktree {
            self.closing_sessions.insert(session.id.clone());
        }

        let worktree_removal = self.deferred_worktree_removal(
            &session,
            project.as_ref().filter(|_| should_remove_worktree),
            branches,
        );
        let busy_message = worktree_removal.as_ref().map(|r| r.busy_message.clone());
        // Announced now, at the start of the delete: from here nothing new may
        // start in the folder, while the removal waits for what already runs there.
        if let Some(removal) = &worktree_removal {
            self.announce_session_removal(
                &removal.session_id,
                &removal.managed.worktree_path,
                session.display_label(),
            );
        }

        // A working-copy recreate waiting to start this agent's tabs again
        // starts none of them, and says the agent was deleted.
        self.stop_agent_restarts(
            &session.id,
            crate::engine::lifecycle::RestartsStop::AgentDeleted,
        );
        // The processes in a folder dux created, gathered before the shutdown moves
        // them to the terminating set; the folder goes once the record is deleted
        // and they have gone.
        if let Some(removal) = folder_removal {
            let pty_ids = self.session_pty_ids(&session.id);
            self.hold_created_folder_removal(removal, pty_ids);
        }
        self.begin_session_tab_shutdown(&session, worktree_removal);

        Self::begin_delete_outcome(&session, worktree, folder_on_delete, sharing, busy_message)
    }

    /// Which agent shares `session`'s worktree, or works in its folder or one inside it:
    /// identity, not occupancy, which the occupancy rule decides before removal.
    fn delete_sharing(&self, session: &AgentSession) -> WorktreeSharing {
        self.sessions
            .iter()
            .find(|s| {
                s.id != session.id
                    && if session.workspace.takes_other_agents() {
                        crate::engine::real_folders::known_folder_holds(
                            session.directory(),
                            s.directory(),
                        )
                    } else {
                        crate::project_browser::same_directory(s.directory(), session.directory())
                    }
            })
            .map_or(WorktreeSharing::Alone, |other| {
                WorktreeSharing::SharedWithAnotherAgent {
                    agent: other.display_label(),
                }
            })
    }

    /// How the delete began, once what it ends has been ended.
    fn begin_delete_outcome(
        session: &AgentSession,
        worktree: WorktreeOnDelete,
        folder_on_delete: FolderOnDelete,
        sharing: WorktreeSharing,
        busy_message: Option<StatusText>,
    ) -> BeginDeleteSessionOutcome {
        if let Some(busy_message) = busy_message {
            logger::info(&format!(
                "deleting session {} at {} (delete_worktree=true; worktree removal deferred until the agent exits)",
                session.id,
                session.directory()
            ));
            // The caller vanishes the session now and mints a keyed op from
            // `busy_message`; the reaper spawns the worker once the PTY is reaped.
            BeginDeleteSessionOutcome::AsyncStarted { busy_message }
        } else {
            logger::info(&format!(
                "deleting session {} at {} (delete_worktree={}, no worktree removal)",
                session.id,
                session.directory(),
                worktree == WorktreeOnDelete::Remove
            ));
            BeginDeleteSessionOutcome::Inline {
                removal: WorktreeRemoval::from_decision(
                    session,
                    worktree,
                    folder_on_delete,
                    sharing,
                    None,
                ),
            }
        }
    }

    /// The removal of the folder dux created for `session` when this delete takes it, or the
    /// refusal if the request names a folder dux may not delete; the record decides, not the
    /// request.
    fn folder_removal_for_delete(
        session: &crate::model::AgentSession,
        folder_on_delete: FolderOnDelete,
        sharing: &WorktreeSharing,
    ) -> Result<Option<super::folder_removal::CreatedFolderRemoval>, StatusText> {
        match (folder_on_delete, session.workspace.folder_removal_right()) {
            (
                FolderOnDelete::Remove | FolderOnDelete::Unasked,
                crate::model::FolderRemovalRight::CreatedByDux { .. },
            ) if *sharing != WorktreeSharing::Alone => Ok(None),
            (
                FolderOnDelete::Keep,
                crate::model::FolderRemovalRight::CreatedByDux { .. }
                | crate::model::FolderRemovalRight::ChosenByUser { .. }
                | crate::model::FolderRemovalRight::ExternalWorktree { .. }
                | crate::model::FolderRemovalRight::NotAFolder,
            )
            | (
                FolderOnDelete::Unasked,
                crate::model::FolderRemovalRight::ChosenByUser { .. }
                | crate::model::FolderRemovalRight::ExternalWorktree { .. }
                | crate::model::FolderRemovalRight::NotAFolder,
            ) => Ok(None),
            (
                FolderOnDelete::Remove | FolderOnDelete::Unasked,
                crate::model::FolderRemovalRight::CreatedByDux { path, identity },
            ) => Ok(Some(super::folder_removal::CreatedFolderRemoval {
                session_id: session.id.clone(),
                path: std::path::PathBuf::from(path),
                identity,
                label: session.display_label(),
            })),
            (
                FolderOnDelete::Remove,
                right @ (crate::model::FolderRemovalRight::ChosenByUser { .. }
                | crate::model::FolderRemovalRight::ExternalWorktree { .. }
                | crate::model::FolderRemovalRight::NotAFolder),
            ) => Err(folder_delete_refusal(&session.display_label(), &right)),
        }
    }

    /// The deferred worktree removal of `session`, when it has a managed working
    /// copy and `project` is given; a standalone folder never enters this pipeline.
    fn deferred_worktree_removal(
        &self,
        session: &crate::model::AgentSession,
        project: Option<&crate::model::Project>,
        branches: &crate::branch_history::BranchDeleteRequest,
    ) -> Option<super::DeferredWorktreeRemoval> {
        match (session.workspace.as_managed(), project) {
            (Some(managed), Some(project)) => Some(super::DeferredWorktreeRemoval {
                session_id: session.id.clone(),
                project_path: project.path.clone(),
                managed: managed.clone(),
                // Decided at request time: the removal runs seconds later, when the
                // agent's PTYs reap and the dialog that asked is gone.
                branches: self.branch_plan_for(&session.id, managed, branches),
                busy_message: crate::status_text![
                    "Removing worktree for agent ",
                    q(session.display_label()),
                    "\u{2026}"
                ],
                // Filled in by `begin_session_tab_shutdown`, which is where the
                // agent's processes are gathered and asked to go.
                processes: super::RemovalProcesses::none(),
            }),
            _ => None,
        }
    }

    fn deferred_removal_occupant(
        &self,
        session_id: &str,
        worktree_path: &str,
        place: RemovalPlace,
    ) -> Option<(StatusText, Option<KeptReason>)> {
        match place {
            RemovalPlace::CreatedFolder => {
                let folder = std::path::Path::new(worktree_path);
                self.folder_occupant(
                    folder,
                    Some(session_id),
                    super::pending_removals::StoppingProcesses::Ended,
                )
                .map(|occupant| {
                    let reason = occupant.reason_for(folder);
                    (StatusText::from(reason.prose().clone()), Some(reason))
                })
            }
            RemovalPlace::Worktree => self
                .worktree_occupied_message(session_id, worktree_path)
                .map(|message| (message, None)),
        }
    }

    fn report_unstarted_removal_worker(
        &self,
        session_id: String,
        db_path: &std::path::Path,
        err: &std::io::Error,
    ) {
        let message = format!("Could not start background worker: {err}");
        crate::logger::error(&message);
        // The removal never ran, so its worktree is where it was.
        forget_pending_removal_in(
            db_path,
            &session_id,
            Some(crate::storage::WorktreeLook::There),
        );
        self.process_registry.unwatch_pending(&session_id);
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                session_id,
                result: Err(StatusText::plain(message)),
                kept_reason: None,
            });
    }

    /// Spawn the worker that removes a deleted agent's worktree, now that its PTY
    /// has been reaped, so files are never removed from under a running process.
    /// Returns the busy message so the caller can mint its keyed status op.
    pub fn dispatch_deferred_worktree_removal(
        &mut self,
        req: super::DeferredWorktreeRemoval,
    ) -> StatusText {
        let super::DeferredWorktreeRemoval {
            session_id,
            project_path,
            managed,
            branches,
            busy_message,
            processes,
        } = req;
        let late_key = self.removal_coordination.final_keys.remove(&session_id);
        self.removal_coordination
            .note_running(&session_id, &project_path, &managed, &branches);
        let worktree_path = managed.worktree_path.clone();
        let place = if self
            .removal_coordination
            .cascade_members
            .contains_key(&session_id)
        {
            RemovalPlace::CreatedFolder
        } else {
            RemovalPlace::Worktree
        };
        // Re-check occupancy: the removal was planned when the delete began and
        // runs seconds later, and another agent can occupy the directory in that
        // window. Keeping it is the safe direction to be wrong in.
        if let Some((message, kept_reason)) =
            self.deferred_removal_occupant(&session_id, &worktree_path, place)
        {
            logger::warn(&message);
            // Withdraw the announcement, forget the recorded request, and answer
            // the delete's spinner rather than leave it to time out.
            self.forget_pending_removal(&session_id);
            self.removal_coordination.claims.remove(&session_id);
            let _ = self
                .worker_tx
                .send(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                    session_id,
                    result: Err(message.clone()),
                    kept_reason,
                });
            return message;
        }
        // The claim was announced when the delete began; a removal that never
        // went through `begin_delete_session` announces it here.
        let claim = self
            .removal_coordination
            .claims
            .remove(&session_id)
            .unwrap_or_else(|| {
                self.removal_coordination
                    .ops
                    .announce_removal(&worktree_path)
            });
        // Guard against a duplicate worker (e.g. a project delete racing the
        // reap); the completion handler clears it.
        self.pending_deletions.insert(session_id.clone());
        self.deletion_busy_messages
            .insert(session_id.clone(), busy_message.clone());
        let wait = self.removal_wait();
        let tx = self.worker_tx.clone();
        // Every process session on the path, whoever started it: a stopping
        // sibling agent, an agent whose worktree was kept, a terminal. All end
        // before git runs, not only this agent's.
        let mut processes = processes;
        processes
            .sessions
            .extend(self.process_sessions_in(std::path::Path::new(&worktree_path)));
        processes.sessions.sort_by_key(|session| session.sid);
        processes.sessions.dedup();
        let registry = self.process_registry.clone();
        let live = self.process_registry.clone();
        let unwatch = self.process_registry.clone();
        let db_path = self.paths.sessions_db_path.clone();
        let unstarted = (session_id.clone(), db_path.clone());
        let spawned = super::spawn_worker::spawn_engine_thread("dux-worktree-remove", move || {
            let outcome = removal_unless_silent(&managed, &project_path, tx.clone(), late_key, {
                let (session_id, project_path) = (session_id.clone(), project_path.clone());
                let (managed, branches, tx) = (managed.clone(), branches.clone(), tx.clone());
                move || {
                    let outcome = perform_deferred_removal_in(
                        &session_id,
                        &project_path,
                        &managed,
                        &branches,
                        &processes,
                        RemovalCoordinationInputs {
                            claim,
                            wait,
                            waiting_tx: Some(&tx),
                            registry,
                            live,
                            db_path: db_path.clone(),
                        },
                        place,
                    );
                    // Finished either way: a failure has told the user what is left,
                    // and running it again at the next start would say it twice.
                    forget_finished_removal(&db_path, &session_id, &managed, &outcome);
                    unwatch.unwatch_pending(&session_id);
                    outcome
                }
            });
            let (result, kept_reason) =
                deferred_removal_result(outcome, place, &managed, &branches);
            let _ = tx.send(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                session_id,
                result,
                kept_reason,
            });
        });
        if let Err(err) = self.track_removal_worker(spawned) {
            self.report_unstarted_removal_worker(unstarted.0, &unstarted.1, &err);
        }
        busy_message
    }

    /// A launch that never came up is the tab's last run ending badly, for every kind of launch;
    /// a tab no agent owns (a failed create, a deleted ghost) records nothing.
    fn mark_launch_never_came_up(
        &mut self,
        tab_id: &TabIdRef,
        launch_id: u64,
        conversation_missing: Option<crate::conversation::MissingWording>,
        launch_error: String,
    ) {
        let Some(owner) = self.owning_session_for_tab(tab_id.as_str()) else {
            return;
        };
        // A conversation the CLI said does not exist gives its own card; any other launch gets
        // the card for a failed launch.
        let (ending, excerpt) = match conversation_missing {
            Some(wording) => (
                crate::tab_verdict::TabRunEnding::ConversationMissing { wording },
                Vec::new(),
            ),
            None => self.failed_launch_card(tab_id, launch_id, launch_error),
        };
        self.mark_tab_run_failed(tab_id, ending, excerpt);
        self.detach_when_nothing_runs(&owner);
    }

    pub(crate) fn process_agent_launch_failed(
        &mut self,
        data: AgentLaunchFailedData,
    ) -> (AgentLaunchFailedOutcome, Option<ResolvedFinal>) {
        let AgentLaunchFailedData { request, message } = data;
        // The spawn error is the whole diagnosis for a launch that never came up,
        // and every arm consumes `message`, so the tab's verdict takes a copy.
        let launch_error = message.message().to_string();
        // Clear the tab-keyed in-flight lock (the slot tab id for the session-slot tab),
        // mirroring the success path in `process_agent_launch_ready`.
        let tab_id = request.tab_id.clone();
        let conversation_missing = request.plan.conversation_missing;
        let session = request.session;
        self.clear_in_flight(&InFlightKey::AgentLaunch(tab_id.clone()));
        let _launch_reservations = LaunchReservations::of(self, tab_id.as_str());

        let outcome = match request.kind {
            AgentLaunchKind::Create { status_op_id, .. } => {
                self.create_launch_failed(&status_op_id, &session, message)
            }
            AgentLaunchKind::Reconnect { .. } => (
                AgentLaunchFailedOutcome::Reconnect {
                    agent_label: session.display_label(),
                    session_id: session.id,
                    message,
                },
                None,
            ),
            AgentLaunchKind::ForceReconnect { .. } => (
                AgentLaunchFailedOutcome::ForceReconnect {
                    agent_label: session.display_label(),
                    session_id: session.id,
                    message,
                },
                None,
            ),
            AgentLaunchKind::ResumeFallback { .. } => {
                self.resume_fallback_launch_failed(&session, &tab_id, message.message());
                (AgentLaunchFailedOutcome::ResumeFallback, None)
            }
            AgentLaunchKind::StartupAutoReopen => {
                logger::error(&format!(
                    "startup auto-reopen failed for agent \"{}\": {}",
                    session.display_label(),
                    message.message(),
                ));
                (
                    AgentLaunchFailedOutcome::StartupAutoReopen {
                        agent_label: session.display_label(),
                        session_id: session.id,
                        message,
                    },
                    None,
                )
            }
            AgentLaunchKind::Tab { is_fresh, .. } => {
                // Ghost-launch guard, as on the success path: a tab whose row was
                // deleted while its launch was in flight is not a real failure.
                // The slot tab is exempt, and the live session is asked because a
                // promotion may have moved the slot.
                let is_slot_tab = self.is_slot_tab_of(SessionIdRef::new(&session.id), &tab_id);
                if !is_slot_tab && !self.agent_tabs.contains_key(&tab_id) {
                    self.forget_launch_that_never_came_up(&tab_id, request.plan.launch_id);
                    self.drop_launch_failure_of_closed_tab(&session.id, &tab_id);
                    return (AgentLaunchFailedOutcome::Silent, None);
                }
                logger::error(&format!(
                    "extra tab {tab_id} launch failed for agent \"{}\": {}",
                    session.display_label(),
                    message.message(),
                ));
                // A brand-new tab whose first spawn failed never had a
                // conversation, so its row goes; an explicit relaunch of a dormant
                // tab keeps it for a retry. A promotion mid-launch moves the slot.
                if is_fresh && !is_slot_tab {
                    // Persist first, as `close_tab` does: drop the in-memory entry
                    // only once the row is gone, so a failed delete leaves a
                    // visible, closeable tab rather than an invisible ghost.
                    match self.session_store.delete_agent_tab(tab_id.as_str()) {
                        Ok(()) => {
                            self.agent_tabs.remove(&tab_id);
                            self.forget_gone_tab(&tab_id);
                        }
                        Err(err) => logger::error(&format!(
                            "failed to delete failed-create extra tab {tab_id}: {err}",
                        )),
                    }
                }
                (
                    AgentLaunchFailedOutcome::Tab {
                        agent_label: session.display_label(),
                        session_id: session.id,
                        tab_id: tab_id.as_str().to_string(),
                        message,
                    },
                    None,
                )
            }
        };
        self.mark_launch_never_came_up(
            &tab_id,
            request.plan.launch_id,
            conversation_missing,
            launch_error,
        );
        self.forget_launch_that_never_came_up(&tab_id, request.plan.launch_id);
        // A failure reported by agent, not tab: move the records following the
        // failed tab to the agent's failure key now, while this is known to be the
        // tab, so a promotion cannot hand them another tab's report.
        if let (
            AgentLaunchFailedOutcome::Reconnect { session_id, .. }
            | AgentLaunchFailedOutcome::ForceReconnect { session_id, .. }
            | AgentLaunchFailedOutcome::StartupAutoReopen { session_id, .. },
            _,
        ) = &outcome
        {
            self.operations.hand_off(
                &crate::operations::launch_binding_key(tab_id.as_str()),
                &crate::operations::launch_failure_key(session_id),
            );
        }
        outcome
    }

    /// Mark agent `session_id` stopped once none of its tabs runs or launches: a tab that started
    /// again at once kept its agent running, and a failed launch of it leaves nothing.
    pub(super) fn detach_when_nothing_runs(&mut self, session_id: &str) {
        if !self.any_tab_active(session_id)
            && self.mark_session_status(session_id, SessionStatus::Detached)
        {
            self.update_pr_sync_sessions();
        }
    }

    /// A launch failure for an extra tab closed while launching is not a real
    /// failure: nothing reaches the screen, but a client following it is told.
    fn drop_launch_failure_of_closed_tab(&mut self, session_id: &str, tab_id: &TabId) {
        logger::info(&format!(
            "dropping launch-failed event for closed extra tab {tab_id} of session {session_id}",
        ));
        self.finish_launch_operations(
            &crate::operations::launch_binding_key(tab_id.as_str()),
            Some(tab_id.as_str()),
            crate::operations::LaunchEnded::Failed,
            "",
            None,
        );
    }

    /// A create whose launch failed: the create op resolves to its keyed error
    /// final so both surfaces replace the create busy with the same message.
    fn create_launch_failed(
        &mut self,
        status_op_id: &str,
        session: &AgentSession,
        message: StatusText,
    ) -> (AgentLaunchFailedOutcome, Option<ResolvedFinal>) {
        self.clear_in_flight(&InFlightKey::CreateAgent);
        self.note_create_finished(status_op_id);
        let create_final = self.resolve_create_op(
            status_op_id,
            &CreateLaunchOutcome::Failed {
                message: message.clone(),
                attempted_name: Some(session.display_label()),
            },
        );
        (
            AgentLaunchFailedOutcome::Create {
                project_id: session.project_id().map(str::to_string),
                message,
            },
            create_final,
        )
    }

    /// A resume fallback's fresh launch failed too: the agent is left detached and
    /// a client following the tab is told, while nothing reaches the screen.
    fn resume_fallback_launch_failed(
        &mut self,
        session: &AgentSession,
        tab_id: &TabId,
        message: &str,
    ) {
        logger::error(&format!(
            "fallback PTY spawn failed for {}: {}",
            session.id, message,
        ));
        if self.mark_session_status(&session.id, SessionStatus::Detached) {
            self.update_pr_sync_sessions();
        }
        self.finish_launch_operations(
            &crate::operations::launch_binding_key(tab_id.as_str()),
            Some(tab_id.as_str()),
            crate::operations::LaunchEnded::Failed,
            &format!(
                "Agent {} could not resume its conversation, and starting it fresh \
                 failed too: {message}",
                session.display_label()
            ),
            None,
        );
    }

    /// Log a pull-request badge move for one session, if it moved. Raised here
    /// because this is where a result becomes what the user sees; a session with
    /// no branch to name logs nothing.
    fn log_pr_badge_change(
        session: Option<&AgentSession>,
        previous: Option<&crate::model::PrInfo>,
        fresh: Option<&crate::model::PrInfo>,
    ) {
        if !crate::gh::pr_badge_changed(previous, fresh) {
            return;
        }
        let Some(branch) = session
            .and_then(|s| s.workspace.as_managed())
            .map(|m| m.branch_name.as_str())
        else {
            return;
        };
        logger::info(&crate::gh::format_pr_change(branch, previous, fresh));
    }

    /// Close the reload barrier opened by `Command::ReloadConfig`: apply the
    /// reloaded config where a deferred command must re-save it, clear the barrier,
    /// then re-apply those commands so their write is the last on disk. The
    /// reaction carries the pre-swap config, and any failure goes last.
    fn process_config_reload_ready(
        &mut self,
        result: Result<crate::worker::ReloadedConfig, String>,
    ) -> EventReaction {
        // The projects the worker built wait for the apply of its config. When
        // it built none, `dux server`'s apply builds them, and the terminal UI
        // keeps the list on screen and asks for another reload.
        let result = result.map(|reloaded| {
            if let Some(reload) = &mut self.reloaded_projects {
                reload.built = reloaded.projects;
                reload.silent = reloaded.silent_projects;
            }
            reloaded.config
        });
        if result.is_err() {
            self.reloaded_projects = None;
        }
        // The integration's state before the reload, put back with the old config
        // so every surface's apply compares with the true state.
        let github_before = self.github_integration_enabled;
        // The reload that read the file is over; how it ended is its owner's to
        // say once the reaction below reaches it.
        self.operations.reload_closed();
        let deferred = std::mem::take(&mut self.deferred_commands);
        let mut deferred_operations = std::mem::take(&mut self.deferred_operations).into_iter();
        let mut deferred_policies = std::mem::take(&mut self.deferred_policies).into_iter();
        let has_deferred = !deferred.is_empty();
        // Pre-swap `self.config` to the reloaded config whenever a deferred command
        // must base a follow-up write on it; with no deferral the engine leaves it
        // alone so the surface can diff old against new.
        let must_preswap = has_deferred;

        // Step 1: compute the primary reaction, applying the reloaded config
        // first when deferred commands must drain. `failure` is the reload-failed
        // modal, or `ConfigAdopted` when engine state could not take all of it.
        let mut failure: Option<EventReaction> = None;
        // The config before this reload, put back before the surfaces see the
        // result so each still diffs old against new and runs what a change asks
        // of it (the Tailscale switch, the restart warning, the bind check).
        let mut before_reload: Option<Config> = None;
        self.reload_origin.reload_finished();
        let bare_apply: Option<EventReaction> = match result {
            Ok(config) => {
                if must_preswap {
                    before_reload = Some(self.config.clone());
                    // Apply the reloaded config so the deferred drain re-mutates it.
                    // A failure keeps the new config anyway, so memory, the writer's
                    // base and the file agree, and the commands re-apply against it.
                    if let Err(err) = self.apply_reloaded_config_for_drain(config) {
                        failure = Some(EventReaction::ConfigAdopted {
                            before: Box::new(
                                before_reload.clone().unwrap_or_else(|| self.config.clone()),
                            ),
                            github_was_enabled: github_before,
                            error: format!("{err:#}"),
                        });
                    }
                    // On success the FINAL config (reloaded + deferred) is surfaced
                    // after the drain below, so there is no bare reaction here.
                    None
                } else {
                    Some(EventReaction::ApplyReloadedConfig(Box::new(config)))
                }
            }
            Err(message) => {
                failure = Some(EventReaction::OpenConfigReloadFailedModal(message));
                None
            }
        };

        // Step 2: clear the barrier after applying the reloaded config and before
        // the drain, so re-applied commands take the normal, non-deferred path.
        self.reload_guard = None;
        self.reloading = false;
        self.resume_clones_after_reload();

        if !must_preswap {
            // No deferral: the bare reloaded config is surfaced for the surface to
            // swap (or the parse error's reaction).
            return bare_apply.or(failure).unwrap_or(EventReaction::Nothing);
        }

        // Step 3: re-apply each deferred command now that the barrier is closed,
        // noting the write count so step 4 can tell whether they wrote.
        let writes_before = self.config_writer.last_written().0;
        // Each re-mutates the current config and eager-writes, so the deferred
        // write is the last one on disk. Whatever happened, the current config is
        // the one in force, so re-applying against it is correct.
        let mut deferred_reactions = Vec::new();
        for command in deferred {
            let operation = deferred_operations.next().flatten();
            // Judged as whoever asked for it, not as whoever is draining it.
            let asked_by = deferred_policies.next().flatten();
            let previous = std::mem::replace(&mut self.dispatch_policy, asked_by);
            let resumes_reload = matches!(command, crate::engine::Command::ReloadConfig);
            if resumes_reload {
                self.reload_origin.deferred_reload_resumes();
            }
            let applied = self.apply_deferred_operation(command, operation);
            if resumes_reload {
                self.reload_origin.end_asking_after_own_write();
            }
            self.dispatch_policy = previous;
            match applied {
                Ok(EventReaction::Nothing) => {}
                Ok(reaction) => deferred_reactions.push(reaction),
                Err(err) => deferred_reactions.push(EventReaction::Status(StatusUpdate::error(
                    format!("A deferred config change failed after reload: {err:#}"),
                ))),
            }
        }

        // Step 4: assemble the final reaction list.
        let mut reactions = Vec::new();
        if failure.is_none() {
            // Success: surface the final config first, so the surface's swap
            // matches engine and disk state and never reverts a deferred change.
            let mut reloaded = match before_reload {
                Some(before) => {
                    self.github_integration_enabled = github_before;
                    std::mem::replace(&mut self.config, before)
                }
                None => self.config.clone(),
            };
            // When deferred commands wrote, the file now holds their last write,
            // not the text the reload read, so that text is the base a later save
            // compares memory with.
            let (writes_after, written) = self.config_writer.last_written();
            if writes_after != writes_before
                && let Some(source) = written
            {
                reloaded.source_text = source;
            }
            // The deferred commands may have changed the projects since the
            // worker read them; the list in force now is the one to adopt.
            self.reloaded_projects = Some(crate::engine::ReloadProjects {
                at_start: self.projects.clone(),
                built: Some(self.projects.clone()),
                silent: Vec::new(),
            });
            reactions.push(EventReaction::ApplyReloadedConfig(Box::new(reloaded)));
        }
        reactions.extend(deferred_reactions);
        if let Some(failure) = failure {
            // Failure goes last so it wins the surface's status line over a
            // deferred save's success message: the reload's outcome is the headline.
            reactions.push(failure);
        }

        EventReaction::Multi(reactions)
    }

    fn process_changed_files_ready(
        &mut self,
        outcome: Result<
            (
                Vec<crate::model::ChangedFile>,
                Vec<crate::model::ChangedFile>,
            ),
            String,
        >,
        worktree: &std::path::Path,
        read: u64,
    ) -> EventReaction {
        // Poll results can outlive their watch: they must not replace another
        // worktree's files, nor report a failure about a watch that has moved on.
        let still_watched = self
            .watched_worktree_path()
            .is_some_and(|current| current == worktree);
        if !still_watched {
            return EventReaction::Nothing;
        }
        // The poller and the refresh worker read on threads of their own: a
        // read that started before one already applied saw an older tree.
        let fresh = self
            .changed_files_refresh
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admit_read(read);
        if !fresh {
            return EventReaction::Nothing;
        }
        let session_id = self.watched_session_id.clone();
        let (staged, unstaged) = match outcome {
            Ok(lists) => lists,
            Err(message) => {
                // A read git could not answer must not be flattened into "no
                // changes": the user gets the shared streak's sentence, the one the
                // browser gets, on the same key. Plain-folder listing logs its own
                // failure start and recovery once in the worker, never per tick.
                let is_plain_folder = session_id
                    .as_deref()
                    .and_then(|id| self.session_git_access(id))
                    .is_some_and(|access| access.lists_plain_folder());
                if !is_plain_folder {
                    crate::logger::error(&format!(
                        "changed-files poll failed for {}: {message}",
                        worktree.display()
                    ));
                }
                return session_id
                    .and_then(|id| {
                        self.note_changed_files_outcome(
                            &id,
                            crate::changes_status::ReadOutcome::Failed,
                        )
                    })
                    .map_or(EventReaction::Nothing, PollerNotice::into_reaction);
            }
        };
        let withdrawal = session_id.and_then(|id| {
            self.note_changed_files_outcome(&id, crate::changes_status::ReadOutcome::Succeeded)
        });
        self.set_changed_files(staged, unstaged);
        match withdrawal {
            Some(notice) => EventReaction::Multi(vec![
                EventReaction::ClampFilesCursor,
                notice.into_reaction(),
            ]),
            None => EventReaction::ClampFilesCursor,
        }
    }

    fn process_pull_completed(
        &mut self,
        repo_path: String,
        target: &PullTarget,
        result: &Result<crate::worker::PullOutcome, String>,
        status: ResolvedFinal,
    ) -> EventReaction {
        match &target {
            PullTarget::Project { .. } => self.end_project_folder_action(&repo_path),
            PullTarget::Session => self.clear_in_flight(&InFlightKey::Pull(repo_path)),
        }
        if let PullTarget::Project { project_id, .. } = &target
            && let Ok(outcome) = &result
            && let Some(branch_name) = outcome.current_branch()
            && let Some(existing) = self.projects.iter_mut().find(|c| c.id == *project_id)
        {
            existing.current_branch.clone_from(branch_name);
            existing.branch_status =
                if existing.leading_branch.as_deref() == Some(&existing.current_branch) {
                    ProjectBranchStatus::Leading
                } else if existing.leading_branch.is_some() {
                    ProjectBranchStatus::NotLeading
                } else {
                    crate::git::branch_status_from_warning(outcome.default_warning())
                };
        }
        let final_reaction = status.into_reaction();
        if matches!(target, PullTarget::Session) && result.is_ok() {
            EventReaction::Multi(vec![final_reaction, EventReaction::ReloadChangedFiles])
        } else {
            final_reaction
        }
    }

    /// Record what a branch-sync pass saw in an agent's HEAD reflog, and the birth
    /// branch's identity when it read one. A failed write asks for another read.
    fn record_branch_sync_history(&mut self, update: &crate::worker::BranchSyncUpdate) {
        if !self.sessions.iter().any(|s| s.id == update.session_id) {
            return;
        }
        if !update.seen.is_empty()
            && let Err(err) = self
                .session_store
                .record_branches_seen(&update.session_id, &update.seen)
        {
            logger::error(&format!(
                "could not record the branches agent {} was on: {err:#}; the next branch check \
                 reads them again",
                update.session_id
            ));
            self.branch_sync_wait
                .history_rescan
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(update.session_id.clone());
        }
        if let Some((name, identity)) = &update.birth_identity
            && let Err(err) =
                self.session_store
                    .fill_birth_identity(&update.session_id, name, identity)
        {
            logger::error(&format!(
                "could not record which branch dux made for agent {}: {err:#}",
                update.session_id
            ));
        }
        self.refresh_branch_history(&update.session_id);
    }

    /// Whether a branch move the branch check saw belongs to a rename still in
    /// flight, which owns the branch until it lands; logs what it saw.
    fn deferred_to_a_rename(&self, session_id: &str, actual_branch: &str) -> bool {
        if !self.is_in_flight(&InFlightKey::BranchRename(session_id.to_string())) {
            return false;
        }
        match self.rename_expected.get(session_id) {
            Some(expected) if expected.matches(actual_branch) => {}
            Some(expected) => logger::warn(&format!(
                "[{session_id}] branch-sync observed unexpected branch '{actual_branch}' \
                 while a rename to '{}' (from '{}') is in flight; deferring until the rename completes",
                expected.new_branch, expected.old_branch,
            )),
            None => logger::debug(&format!(
                "[{session_id}] branch-sync skipped mid-rename (no expected branch recorded); actual '{actual_branch}'",
            )),
        }
        true
    }

    fn process_branch_sync_ready(
        &mut self,
        updates: Vec<crate::worker::BranchSyncUpdate>,
    ) -> EventReaction {
        let mut moved: Vec<String> = Vec::new();
        let mut unsaved: Vec<StatusUpdate> = Vec::new();
        let mut identified = false;
        let mut verdict_changed = false;
        for update in updates {
            if let Some(changed) = self.take_worktree_verdict(&update) {
                verdict_changed |= changed;
                continue;
            }
            // Read before the verdict on its folder changed to one git may not run
            // under: whatever it saw is not this agent's worktree any more.
            if self.worktree_out_of_reach(&update.session_id) {
                continue;
            }
            self.record_branch_sync_history(&update);
            identified |= update.birth_identity.is_some();
            let crate::worker::BranchSyncUpdate {
                session_id,
                moved_to,
                ..
            } = update;
            let Some(actual_branch) = moved_to else {
                continue;
            };
            // Rename completion owns the authoritative branch mutation while a rename is active.
            if self.deferred_to_a_rename(&session_id, &actual_branch) {
                continue;
            }
            if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id)
                && session.branch_name() != Some(actual_branch.as_str())
            {
                let label = session.display_label();
                let Some((previous, original)) = session
                    .workspace
                    .project_worktree()
                    .map(|w| (w.branch_name.to_string(), w.initial_branch.to_string()))
                else {
                    continue;
                };
                // A drift dux could not save is met on every branch check; log and
                // report it once, until it saves or moves on.
                let reported = self.unsaved_branch_drifts.get(&session_id) == Some(&actual_branch);
                if !reported {
                    logger::warn(&branch_drift_log_line(
                        &session.id,
                        &label,
                        &actual_branch,
                        &previous,
                        &original,
                    ));
                }
                let previous_updated_at = session.updated_at;
                session.workspace.set_branch_name(&actual_branch);
                session.updated_at = Utc::now();
                if let Err(err) = self.session_store.upsert_session(session) {
                    // Memory keeps what the database holds, so the next check sees
                    // the drift again and saves it once writes work.
                    session.workspace.set_branch_name(&previous);
                    session.updated_at = previous_updated_at;
                    if !reported {
                        logger::error(&format!(
                            "failed to persist branch-sync update for {session_id} (new branch: \
                             {actual_branch:?}): {err}",
                        ));
                        unsaved.push(unsaved_branch_drift(
                            &session_id,
                            &label,
                            &actual_branch,
                            &err,
                        ));
                        self.unsaved_branch_drifts
                            .insert(session_id.clone(), actual_branch);
                    }
                    continue;
                }
                self.unsaved_branch_drifts.remove(&session_id);
                // A drift onto another branch ends any claim that the agent is on
                // the branch dux minted under a new name.
                if let Err(err) = self.session_store.delete_minted_branch_rename(&session.id) {
                    logger::error(&format!(
                        "failed to forget the minted branch rename for {}: {err}",
                        session.id,
                    ));
                }
                moved.push(session.id.clone());
            }
        }
        let mut reactions: Vec<EventReaction> =
            unsaved.into_iter().map(EventReaction::Status).collect();
        if moved.is_empty() {
            // A birth branch identified, or a record unread, has the plan read again.
            let rebuilt_changed = (identified || !self.unread_worktrees.is_empty())
                && self.rebuild_plan_reporting_verdicts();
            if verdict_changed || rebuilt_changed {
                reactions.push(EventReaction::RebuildLeftItems);
            }
        } else {
            self.update_branch_sync_sessions();
            // The pull-request plan names the branch too, and the branch moved to
            // may already have a pull request, so ask about it once now.
            self.update_pr_sync_sessions();
            for session_id in moved {
                self.request_branch_pr_check(&session_id);
            }
            reactions.push(EventReaction::RebuildLeftItems);
        }
        match reactions.len() {
            0 => EventReaction::Nothing,
            1 => reactions.pop().unwrap_or(EventReaction::Nothing),
            _ => EventReaction::Multi(reactions),
        }
    }

    /// Rebuild the branch-sync plan, which reads every agent's worktree record; answers
    /// whether which records are unread, or which worktrees were replaced, changed.
    fn rebuild_plan_reporting_verdicts(&mut self) -> bool {
        let unread = self.unread_worktrees.clone();
        let replaced = self.replaced_worktrees.clone();
        self.update_branch_sync_sessions();
        self.unread_worktrees != unread || self.replaced_worktrees != replaced
    }

    /// Record that a pass found another folder at agent `session_id`'s worktree while record
    /// `record` still holds `compared`; answers the live agents of the worktree when it changed.
    fn note_worktree_replaced(
        &self,
        session_id: &str,
        record: crate::storage::WorktreeRecordId,
        compared: crate::leftover_folders::FolderIdentity,
    ) -> Vec<String> {
        match self
            .session_store
            .note_worktree_replaced(record, Some(compared))
        {
            Ok(agents) => {
                if !agents.is_empty() {
                    logger::warn(&format!(
                        "[{session_id}] the folder at the agent's worktree is not the one dux \
                         made, so its branch is no longer followed there"
                    ));
                }
                agents
            }
            Err(err) => {
                logger::warn(&format!(
                    "could not record that the worktree of agent {session_id} was replaced: \
                     {err:#}"
                ));
                Vec::new()
            }
        }
    }

    /// What a pass found at an agent's worktree, learned for every agent of that worktree only
    /// when its write changed the record; `None` when it read the branch, else whether it changed.
    fn take_worktree_verdict(&mut self, update: &crate::worker::BranchSyncUpdate) -> Option<bool> {
        if let Some((record, compared)) = update.replaced {
            let agents = self.note_worktree_replaced(&update.session_id, record, compared);
            return Some(agents.iter().fold(false, |changed, agent| {
                self.learn_worktree_replaced(agent) | changed
            }));
        }
        let (record, compared) = update.returned?;
        let agents = self.note_worktree_returned(&update.session_id, record, compared);
        Some(agents.iter().fold(false, |changed, agent| {
            self.learn_worktree_returned(agent) | changed
        }))
    }

    /// Record that a pass found the folder dux made back at agent `session_id`'s worktree while
    /// record `record` still holds `compared`; answers the live agents of the worktree when it changed.
    fn note_worktree_returned(
        &self,
        session_id: &str,
        record: crate::storage::WorktreeRecordId,
        compared: crate::leftover_folders::FolderIdentity,
    ) -> Vec<String> {
        match self.session_store.note_worktree_returned(record, compared) {
            Ok(agents) => {
                if !agents.is_empty() {
                    logger::info(&format!(
                        "[{session_id}] the folder dux made is back at the agent's worktree, so \
                         dux works in it again"
                    ));
                }
                agents
            }
            Err(err) => {
                logger::warn(&format!(
                    "could not record that the worktree of agent {session_id} is back: {err:#}"
                ));
                Vec::new()
            }
        }
    }

    fn process_worktree_remove_completed(
        &mut self,
        session_id: String,
        result: Result<RemovedBranches, StatusText>,
        kept_reason: Option<&KeptReason>,
    ) -> EventReaction {
        self.pending_deletions.remove(&session_id);
        self.closing_sessions.remove(&session_id);
        // Its row is gone (the worker cleared it), so nothing keeps it current.
        self.process_registry.unwatch_pending(&session_id);
        let our_busy_message = self.deletion_busy_messages.remove(&session_id);
        self.removal_coordination.labels.remove(&session_id);
        // A project gone, or going, since the removal started takes its worktree
        // manager with it, which a kept worktree's final must not send anyone to.
        let project_gone = self
            .removal_coordination
            .running_in_project
            .remove(&session_id)
            .is_some_and(|running| {
                self.project_is_being_deleted(&running.project_id)
                    || !self
                        .projects
                        .iter()
                        .any(|project| project.id == running.project_id)
            });
        // Noted after the removal started when it started at once.
        self.removal_coordination.final_keys.remove(&session_id);
        // A removal that was one agent of a project deletion reports into that
        // deletion's single final rather than as a delete of its own.
        let cascade_failure = match (&result, kept_reason) {
            (Ok(_), _) => None,
            (Err(_), Some(reason)) => Some(reason.clone()),
            (Err(message), None) => Some(KeptReason::NeedsInstruction(
                message
                    .prose()
                    .cloned()
                    .unwrap_or_else(|| crate::prose::Prose::from(message.message())),
            )),
        };
        if let Some(reaction) =
            self.cascade_removal_completed(&session_id, cascade_failure.as_ref())
        {
            return reaction;
        }
        match (result, kept_reason) {
            (Ok(branches), _) => EventReaction::WorktreeRemoveSucceeded {
                session_id,
                branches,
                our_busy_message,
            },
            (Err(reason), Some(kept)) if kept.keeps_without_failing() => {
                let said = kept.said();
                let branches = kept.branch_outcomes().to_vec();
                let reason = if project_gone {
                    StatusText::from(super::removal::kept_for_a_deleted_project(kept).into_prose())
                } else {
                    reason
                };
                EventReaction::WorktreeRemoveKept {
                    session_id,
                    reason,
                    said,
                    branches,
                }
            }
            (Err(message), _) => EventReaction::WorktreeRemoveFailed {
                session_id,
                message,
            },
        }
    }

    fn process_worktree_remove_waiting(
        &mut self,
        session_id: String,
        waiting_for: &str,
    ) -> EventReaction {
        if let Some(reaction) = self.cascade_removal_waiting(&session_id, waiting_for) {
            return reaction;
        }
        let label = self
            .removal_coordination
            .labels
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| session_id.clone());
        EventReaction::WorktreeRemoveWaiting {
            message: crate::engine::removal_waiting_message(&label, waiting_for),
            session_id,
        }
    }

    fn process_branch_rename_completed(
        &mut self,
        session_id: &str,
        new_branch: &str,
        previous_title: Option<String>,
        result: &Result<(), String>,
        mut status: ResolvedFinal,
    ) -> EventReaction {
        match &result {
            Ok(()) => {
                self.record_minted_branch_rename(session_id, new_branch);
                if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
                    let saved = session.clone();
                    let label = session.display_label();
                    if let Some(managed) = session.workspace.as_managed_mut() {
                        let previous = managed.branch_name.clone();
                        let original = managed.initial_branch.clone();
                        logger::info(&branch_rename_log_line(
                            &session.id,
                            &label,
                            new_branch,
                            &previous,
                            &original,
                        ));
                        managed.branch_name = new_branch.to_string();
                    }
                    // The optimistic title was the new branch name; kept as a custom
                    // title it would pin the label, so a later branch rename would
                    // leave the label behind. Without one it follows the branch.
                    if session.title.as_deref() == Some(new_branch) {
                        session.title = None;
                    }
                    session.updated_at = Utc::now();
                    if let Err(err) = self.session_store.upsert_session(session) {
                        logger::error(&format!(
                            "failed to persist branch rename for {} (new branch: {}): {err}",
                            session.id, new_branch,
                        ));
                        // Memory keeps what the database holds, so the branch check
                        // saves the new name once the database takes writes again.
                        let old_branch = saved.branch_name().unwrap_or_default().to_string();
                        *session = saved;
                        status.outcome = crate::engine::Final::warning(crate::status_text![
                            "Renamed git branch ",
                            q(old_branch),
                            " to ",
                            q(new_branch),
                            format!(
                                ", but dux could not save the agent's new branch name: {err:#}. \
                                 dux saves it the next time it checks the agent's branch, once \
                                 its database can be written again; until then the agent may \
                                 show the old branch name. Check that the disk has room, and \
                                 see dux.log."
                            )
                        ]);
                    }
                }
                self.update_branch_sync_sessions();
                // So does the pull-request plan, which asks GitHub by branch, and
                // the renamed branch is asked about once now.
                self.update_pr_sync_sessions();
                self.request_branch_pr_check(session_id);
            }
            Err(err) => {
                self.revert_failed_branch_rename(
                    session_id,
                    new_branch,
                    previous_title,
                    err,
                    &mut status,
                );
            }
        }
        // A removal that began while the rename ran captured the old name; record
        // the new one before the hold is released, so it deletes the right branch.
        if result.is_ok()
            && let Some(expected) = self.rename_expected.get(session_id)
        {
            // The branch list follows the rename: it is the same branch.
            if let Err(err) = self.session_store.rename_history_branch(
                session_id,
                &expected.old_branch,
                new_branch,
            ) {
                logger::error(&format!(
                    "could not follow the rename of {} into agent {session_id}'s branch list: \
                     {err:#}",
                    expected.old_branch
                ));
            }
            self.removal_coordination.ops.record_branch_rename(
                &crate::worktree_ops::HoldOwner::InFlight(InFlightKey::BranchRename(
                    session_id.to_string(),
                )),
                &expected.old_branch,
                new_branch,
            );
            // And into the recorded request, so a removal a later start
            // finishes after a crash deletes the branch by its new name too.
            if let Err(err) = self.session_store.rename_pending_removal_branch(
                session_id,
                &expected.old_branch,
                new_branch,
            ) {
                logger::warn(&format!(
                    "could not follow the rename of {} into its pending removal: {err:#}",
                    expected.old_branch
                ));
            }
        }
        self.clear_in_flight(&InFlightKey::BranchRename(session_id.to_string()));
        self.rename_expected.remove(session_id);
        self.refresh_branch_history(session_id);
        EventReaction::Multi(vec![
            EventReaction::RebuildLeftItems,
            status.into_reaction(),
        ])
    }

    /// Record whether the renamed branch is still the one dux minted: a rename
    /// moves the branch, so it stays minted under its new name and the
    /// pull-request age guard keeps holding. A failed write is logged.
    fn record_minted_branch_rename(&self, session_id: &str, new_branch: &str) {
        let renamed_from = self.minted_branch_rename(session_id);
        let was_minted = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.branch_minted_at(renamed_from.as_deref()))
            .is_some();
        // A rename of any other branch is not the minted one moving, and
        // a marker left from an earlier rename must not carry over to it.
        let recorded = if was_minted {
            self.session_store
                .set_minted_branch_rename(session_id, new_branch)
        } else {
            self.session_store.delete_minted_branch_rename(session_id)
        };
        if let Err(err) = recorded {
            logger::error(&format!(
                "failed to record whether {session_id}'s branch {new_branch} is the one dux minted: {err}"
            ));
        }
    }

    /// A branch rename git refused: the optimistic title goes back, and when even
    /// that cannot be saved, `status` says the agent keeps showing the new name.
    fn revert_failed_branch_rename(
        &mut self,
        session_id: &str,
        new_branch: &str,
        previous_title: Option<String>,
        err: &str,
        status: &mut ResolvedFinal,
    ) {
        logger::warn(&format!(
            "[{session_id}] agent rename to {new_branch} failed: {err}"
        ));
        if let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) {
            let saved = session.clone();
            session.title = previous_title;
            session.updated_at = Utc::now();
            if let Err(save_err) = self.session_store.upsert_session(session) {
                logger::error(&format!(
                    "failed to persist branch-rename revert for {}: {save_err}",
                    session.id,
                ));
                // The optimistic name is still what the database
                // holds, so it is what the agent keeps showing.
                *session = saved;
                status.outcome = crate::engine::Final::error(crate::status_text![
                    "Could not rename the agent's git branch to ",
                    q(new_branch),
                    format!(
                        ": {err}. dux could not put the agent's old name back either: \
                         {save_err:#}, so it keeps showing "
                    ),
                    q(new_branch),
                    ". Rename it again once dux can write its database; check that \
                     the disk has room, and see dux.log."
                ]);
            }
        }
    }

    fn process_gh_status_checked(
        &mut self,
        generation: u64,
        outcome: crate::gh::GhProbe,
    ) -> EventReaction {
        if generation != self.gh_probe.generation {
            logger::debug(&format!(
                "[gh-integration] discarding a stale host probe result \
                 (generation {generation}, current {})",
                self.gh_probe.generation,
            ));
            return EventReaction::Nothing;
        }
        let decisive = !matches!(outcome, crate::gh::GhProbe::Transient(_));
        // What the surfaces publish is the composite (integration on and `gh`
        // usable), so the transition is measured on that, not the raw status: a
        // probe moving NotInstalled to Unreachable changes nothing visible.
        let was_available = self.pr_agent_command_available();
        let hosts_before = self.clone_github_hosts();
        let (status, unreachable_reason) = self.adopt_gh_probe(outcome);
        self.gh_status = status;
        if matches!(status, GhStatus::Available) && self.github_integration_enabled {
            logger::info(&format!(
                "[gh-integration] gh CLI is available; host policy: {:?}",
                self.github_host_policy(),
            ));
            self.seed_pull_requests_from_store();
            self.update_pr_sync_sessions();
            self.spawn_pr_sync_worker();
            self.spawn_initial_pr_refresh();
        } else {
            let retry = self.gh_probe_log_retry_clause();
            logger::info(&format!(
                "[gh-integration] gh status: {:?}, integration enabled: {}{retry}",
                status, self.github_integration_enabled,
            ));
            if decisive {
                self.disarm_pr_sync();
            }
        }
        let now_available = self.pr_agent_command_available();
        // An on-demand re-check reports its outcome whatever it is: the user
        // asked a question and is owed the answer, including "still not".
        let asked_for = std::mem::take(&mut self.gh_probe.announce_outcome);
        let changed = was_available != now_available;
        let mut reactions = Vec::new();
        if changed {
            reactions.push(EventReaction::GhAvailabilityChanged {
                available: now_available,
            });
        } else if self.clone_github_hosts() != hosts_before {
            reactions.push(EventReaction::GithubFactsChanged);
        }
        // Silent on success: a status goes out when the user asked, whatever the
        // answer, or when availability was lost; a working `gh` is the expected
        // state. Silence also stops a happy boot probe covering an earlier warning.
        if asked_for || (changed && !now_available) {
            reactions.push(EventReaction::Status(
                self.gh_availability_status(unreachable_reason.as_deref()),
            ));
        }
        match reactions.len() {
            0 => EventReaction::Nothing,
            1 => reactions.pop().expect("one reaction"),
            _ => EventReaction::Multi(reactions),
        }
    }

    /// The status a probe result puts dux in, and the reason a transient
    /// failure gave, adopting the host policy a decisive answer carries.
    fn adopt_gh_probe(&mut self, outcome: crate::gh::GhProbe) -> (GhStatus, Option<String>) {
        match outcome {
            crate::gh::GhProbe::NotInstalled => {
                self.set_github_host_policy(crate::gh::GithubHostPolicy::DenyAll);
                self.set_github_git_protocols(std::collections::BTreeMap::default());
                (GhStatus::NotInstalled, None)
            }
            crate::gh::GhProbe::Transient(reason) => {
                logger::info(&format!(
                    "[gh-integration] gh host probe did not decide ({reason}); \
                     keeping the last known host policy, and dux will retry",
                ));
                // A transient answer never overwrites a decision dux already holds;
                // it only names the state dux is genuinely in when it has none:
                // unreachable, not logged out.
                let status = if matches!(self.gh_status, GhStatus::Unknown) {
                    GhStatus::Unreachable
                } else {
                    self.gh_status
                };
                (status, Some(reason))
            }
            crate::gh::GhProbe::Decided {
                available,
                policy,
                protocols,
            } => {
                self.set_github_host_policy(policy);
                self.set_github_git_protocols(protocols);
                let status = if available {
                    GhStatus::Available
                } else {
                    GhStatus::NotAuthenticated
                };
                (status, None)
            }
        }
    }

    /// The clause `dux.log` gets about whether dux will ask `gh` again, so a reader
    /// need not guess whether a bad answer is permanent. Empty when integration is
    /// off.
    fn gh_probe_log_retry_clause(&self) -> String {
        if !self.github_integration_enabled {
            return String::new();
        }
        let interval = self.github_probe_interval();
        if interval.is_zero() {
            return "; the periodic re-check is disabled, so re-check on demand \
                 from the command palette or the web app menu"
                .to_string();
        }
        format!(
            "; dux will retry every {}s until GitHub features work again",
            interval.as_secs(),
        )
    }

    /// The user-facing sentence for the state GitHub integration is in now, on the
    /// one shared key so a later transition replaces it instead of stacking.
    fn gh_availability_status(&self, unreachable_reason: Option<&str>) -> StatusUpdate {
        if self.pr_agent_command_available() {
            return StatusUpdate::info(
                "GitHub integration is available: gh is installed and logged in, so \
                 pull requests can be attached, opened and used to create agents again.",
            )
            .with_key(GH_AVAILABILITY_STATUS_KEY);
        }
        // A probe that failed transiently reports that, whatever last-known-good
        // status stands: the reason this attempt failed is what the user is owed.
        // "Nobody is logged in" would accuse a login gh never looked at.
        if let Some(reason) = unreachable_reason
            && self.github_integration_enabled
        {
            return StatusUpdate::warning(format!(
                "GitHub features are paused: gh could not be reached ({reason}). {}",
                self.gh_retry_sentence(),
            ))
            .with_key(GH_AVAILABILITY_STATUS_KEY);
        }
        // The setting wins over anything gh said: it can be switched off while a
        // re-check is in flight, and the answer must name what the user changed,
        // not accuse them of being logged out.
        let cause = if self.github_integration_enabled {
            match self.gh_status {
                GhStatus::NotInstalled => {
                    "the gh CLI is not on PATH (install it from https://cli.github.com)".to_string()
                }
                GhStatus::NotAuthenticated => {
                    "gh reports that nobody is logged in (run: gh auth login)".to_string()
                }
                // Available cannot arrive here; sharing the arm describes the
                // unreachable states without claiming something specific about them.
                GhStatus::Available | GhStatus::Unreachable | GhStatus::Unknown => {
                    match unreachable_reason {
                        Some(reason) => format!("gh could not be reached ({reason})"),
                        None => "gh could not be reached".to_string(),
                    }
                }
            }
        } else {
            "the GitHub integration is turned off in your config".to_string()
        };
        StatusUpdate::warning(format!(
            "GitHub features are paused: {cause}. {}",
            self.gh_retry_sentence(),
        ))
        .with_key(GH_AVAILABILITY_STATUS_KEY)
    }

    /// What happens next, which is the half of the message the user can act on.
    fn gh_retry_sentence(&self) -> String {
        let interval = self.github_probe_interval();
        if !self.github_integration_enabled {
            "Turn the integration back on to use them.".to_string()
        } else if interval.is_zero() {
            "The periodic re-check is disabled (ui.github_probe_interval_secs = 0), so \
             re-check on demand from the TUI command palette or the web app menu."
                .to_string()
        } else {
            format!(
                "dux re-checks every {}s, and you can re-check now from the TUI command \
                 palette or the web app menu.",
                interval.as_secs(),
            )
        }
    }

    /// Whether a sync answer for `session_id` still has an agent to apply to,
    /// clearing its check's guard and stamping its debounce either way.
    fn pr_status_result_is_current(&mut self, session_id: &str, checked_at: Instant) -> bool {
        self.clear_in_flight(&InFlightKey::PrCheck(session_id.to_string()));
        if !self.sessions.iter().any(|session| session.id == session_id) {
            logger::debug(&format!(
                "[gh-integration] dropping PR result for deleted session {session_id}",
            ));
            return false;
        }
        self.pr_last_checked
            .insert(session_id.to_string(), checked_at);
        true
    }

    /// Say that a pull request status dux just fetched did not reach SQLite, the
    /// only thing that carries it across a restart.
    fn report_unsaved_pr_status(&self, session_id: &str, error: &str) {
        let label = self
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .map_or_else(
                || session_id.to_string(),
                super::super::model::AgentSession::display_label,
            );
        self.post_status(crate::poller_status::pr_status_not_saved(
            session_id, &label, error,
        ));
    }

    /// Store what one sync brought back for an agent: an answer adds or updates a
    /// row and never removes one, keeping its attached/hidden state and order. A
    /// new row is hidden when detection was off at its creation. Reports what changed.
    pub(crate) fn apply_pr_sync_answers(
        &mut self,
        session_id: &str,
        answers: Vec<crate::worker::PrSyncAnswer>,
        asked: Vec<(String, crate::worker::BranchAskRecord)>,
        now: chrono::DateTime<Utc>,
    ) -> PrSyncApplied {
        if !asked.is_empty() {
            let asks = self
                .pr_branch_asks
                .entry(session_id.to_string())
                .or_default();
            asks.extend(asked);
        }
        let previous = self
            .shown_pr(session_id)
            .map(crate::model::AgentPr::to_info);
        let before = self.agent_prs.get(session_id).cloned().unwrap_or_default();
        let mut rows = before.clone();
        let cutoff = self
            .pr_prefs
            .get(session_id)
            .and_then(|prefs| prefs.hide_created_before);
        let prefs_unread = self.pr_prefs_retry_at.is_some();
        let mut touched: Vec<usize> = Vec::new();
        for answer in answers {
            let (info, found) = match answer {
                crate::worker::PrSyncAnswer::Found(info) => (info, true),
                crate::worker::PrSyncAnswer::Refreshed(info) => (info, false),
                crate::worker::PrSyncAnswer::Unanswered(key) => {
                    if let Some(index) = rows.iter().position(|row| row.is(&key)) {
                        rows[index].last_refreshed_at = Some(now);
                        if !touched.contains(&index) {
                            touched.push(index);
                        }
                    }
                    continue;
                }
            };
            let key =
                crate::model::PrKey::new(info.host.clone(), info.owner_repo.clone(), info.number);
            let index = if let Some(index) = rows.iter().position(|row| row.is(&key)) {
                rows[index].refresh_from(&info);
                rows[index].found |= found;
                index
            } else if found && !prefs_unread {
                let mut row = crate::model::AgentPr::found(&info, now);
                row.hidden = cutoff.is_some_and(|cutoff| {
                    info.gh_created_at.is_none_or(|created| created < cutoff)
                });
                rows.push(row);
                rows.len() - 1
            } else {
                continue;
            };
            rows[index].last_refreshed_at = Some(now);
            if !touched.contains(&index) {
                touched.push(index);
            }
        }
        for &index in &touched {
            if let Err(err) = self.session_store.upsert_agent_pr(session_id, &rows[index]) {
                logger::error(&format!(
                    "failed to persist PR status for {session_id} (PR #{}): {err}",
                    rows[index].number,
                ));
                self.report_unsaved_pr_status(session_id, &err.to_string());
            }
        }
        // When GitHub last answered is bookkeeping, not anything an agent
        // shows, so it alone moves no revision.
        let shown_changed = rows.len() != before.len()
            || rows.iter().zip(&before).any(|(new, old)| {
                let mut old = old.clone();
                old.last_refreshed_at = new.last_refreshed_at;
                *new != old
            });
        if shown_changed {
            self.set_agent_prs(session_id, rows);
        } else if !touched.is_empty() {
            self.agent_prs.insert(session_id.to_string(), rows);
        }
        Self::log_pr_badge_change(
            self.sessions
                .iter()
                .find(|session| session.id == session_id),
            previous.as_ref(),
            self.shown_pr(session_id)
                .map(crate::model::AgentPr::to_info)
                .as_ref(),
        );
        if shown_changed {
            PrSyncApplied::Shown
        } else if touched.is_empty() {
            PrSyncApplied::Nothing
        } else {
            PrSyncApplied::Bookkeeping
        }
    }

    fn process_pr_status_ready(
        &mut self,
        results: Vec<crate::worker::PrStatusResult>,
    ) -> EventReaction {
        let checked_at = Instant::now();
        let now = Utc::now();
        let mut all = PrStatusApplied::default();
        let mut finished: Vec<String> = Vec::new();
        for result in results {
            finished.push(result.session_id.clone());
            let applied = self.apply_pr_status_result(result, checked_at, now);
            all.changed |= applied.changed;
            all.plan_stale |= applied.plan_stale;
        }
        for session_id in finished {
            // A refresh someone asked for may have been waiting for this check.
            self.start_waiting_pr_refresh(&session_id);
            // Each finished check may have been holding up the one an agent is
            // owed for the branch it moved to.
            self.retry_owed_branch_check(&session_id);
        }
        self.settle_pr_status(all)
    }

    /// Apply what one check brought back for one agent, unless the agent is gone.
    pub(crate) fn apply_pr_status_result(
        &mut self,
        result: crate::worker::PrStatusResult,
        checked_at: Instant,
        now: chrono::DateTime<Utc>,
    ) -> PrStatusApplied {
        let crate::worker::PrStatusResult {
            session_id,
            asked_at,
            answers,
            asked,
            own_repo,
        } = result;
        let mut applied = PrStatusApplied::default();
        if !self.pr_status_result_is_current(&session_id, checked_at) {
            return applied;
        }
        applied.current = true;
        // Only information is compared by when it was asked: an answer about a pull request is
        // dropped when a later ask already answered it; nothing else is held back for being old.
        let answers: Vec<_> = answers
            .into_iter()
            .filter(|answer| match answer {
                crate::worker::PrSyncAnswer::Found(info)
                | crate::worker::PrSyncAnswer::Refreshed(info) => {
                    let key = crate::model::PrKey::new(
                        info.host.clone(),
                        info.owner_repo.clone(),
                        info.number,
                    );
                    let admitted = self.pr_sync.admit_answer(&session_id, &key, asked_at);
                    if !admitted {
                        logger::debug(&format!(
                            "[gh-integration] dropping PR #{} for {session_id}: a later ask already answered",
                            info.number
                        ));
                    }
                    admitted
                }
                crate::worker::PrSyncAnswer::Unanswered(_) => true,
            })
            .collect();
        let asked = if asked.is_empty() || self.pr_sync.admit_branch_records(&session_id, asked_at)
        {
            asked
        } else {
            Vec::new()
        };
        if let Some(own_repo) = own_repo {
            applied.changed |= self.record_own_pr_repository(&session_id, own_repo);
        }
        applied.plan_stale |= !asked.is_empty();
        match self.apply_pr_sync_answers(&session_id, answers, asked, now) {
            PrSyncApplied::Shown => applied.changed = true,
            PrSyncApplied::Bookkeeping => applied.plan_stale = true,
            PrSyncApplied::Nothing => {}
        }
        applied
    }

    /// Bring the pull-request plan and the list up to date after checks were applied.
    pub(crate) fn settle_pr_status(&mut self, applied: PrStatusApplied) -> EventReaction {
        if !applied.changed {
            if applied.plan_stale {
                self.write_pr_sync_plan();
            }
            return EventReaction::Nothing;
        }
        self.update_pr_sync_sessions();
        EventReaction::RebuildLeftItems
    }

    fn process_create_agent_branch_inspected(
        &mut self,
        project: Project,
        result: Result<CreateAgentBranchInspection, StatusText>,
    ) -> EventReaction {
        match result {
            Ok(inspection) => {
                if let Some(existing) = self.projects.iter_mut().find(|item| item.id == project.id)
                {
                    existing
                        .current_branch
                        .clone_from(&inspection.current_branch);
                    existing.leading_branch = Some(inspection.leading_branch.clone());
                    existing.branch_status = if existing.current_branch == inspection.leading_branch
                    {
                        ProjectBranchStatus::Leading
                    } else {
                        ProjectBranchStatus::NotLeading
                    };
                }
                EventReaction::ContinueCreateAgentAfterInspection {
                    project,
                    inspection,
                }
            }
            Err(error) => EventReaction::Status(StatusUpdate::error(error)),
        }
    }

    fn process_project_branch_status_ready(
        &mut self,
        project_id: &str,
        result: Result<(String, ProjectBranchStatus), String>,
    ) -> EventReaction {
        match result {
            Ok((current_branch, branch_status)) => {
                if let Some(project) = self.projects.iter_mut().find(|item| item.id == project_id) {
                    project.current_branch = current_branch;
                    project.branch_status = branch_status;
                }
            }
            Err(error) => logger::debug(&format!(
                "project branch status inspection failed for {project_id}: {error}"
            )),
        }
        EventReaction::Nothing
    }

    fn process_initial_commit_created(
        &mut self,
        add: crate::worker::InitialCommitAdd,
        result: Result<(), crate::status_text::StatusText>,
        status_op_id: Option<String>,
    ) -> EventReaction {
        self.clear_in_flight(&InFlightKey::InitialCommit(add.path.clone()));
        match result {
            Ok(()) => EventReaction::AddProjectAfterInitialCommit {
                path: add.path,
                name: add.name,
                branch: add.branch,
                leading_branch: add.leading_branch,
                initialized_repo: add.initialized_repo,
                seeded_gitignore: add.seeded_gitignore,
                seed_warning: add.seed_warning,
                status_op_id,
            },
            Err(error) => {
                logger::error(&format!("initial commit failed for {}: {error}", add.path));
                let seed_warning = add
                    .seed_warning
                    .clone()
                    .map(|warning| EventReaction::Status(StatusUpdate::warning(warning)));
                let error_final = if let Some(id) = status_op_id
                    && let Some(op) = self.pending_web_add_project_ops.remove(&id)
                {
                    op.resolve(&crate::engine::WebAddProjectOutcome::AddFailed { message: error })
                        .into_reaction()
                } else {
                    EventReaction::Status(StatusUpdate::error(error))
                };
                match seed_warning {
                    Some(warning) => EventReaction::Multi(vec![warning, error_final]),
                    None => error_final,
                }
            }
        }
    }

    fn process_checkout_project_default_branch_inspected(
        &mut self,
        project: Project,
        result: Result<(String, Option<BranchWarningKind>), String>,
        status_op_id: Option<String>,
    ) -> EventReaction {
        // Every answer but a known default ends the chain here; that one hands
        // the repository on to the switch, whose completion releases it.
        if !matches!(result, Ok((_, Some(BranchWarningKind::Known { .. })))) {
            self.end_project_folder_action(&project.path);
        }
        match result {
            Ok((current_branch, warning_kind)) => match warning_kind {
                Some(BranchWarningKind::Known { default_branch }) => {
                    let mut project = project;
                    project.current_branch = current_branch;
                    EventReaction::DispatchProjectDefaultBranchCheckout {
                        project,
                        default_branch,
                        status_op_id,
                    }
                }
                Some(BranchWarningKind::Heuristic) => {
                    if let Some(id) = status_op_id
                        && let Some(op) = self.pending_web_checkout_ops.remove(&id)
                    {
                        op.resolve(&crate::engine::WebCheckoutOutcome::Heuristic { current_branch })
                            .into_reaction()
                    } else {
                        EventReaction::Status(StatusUpdate::error(crate::status_text![
                            "Can't determine the default branch for project ",
                            q(project.name),
                            " while it is on ",
                            q(current_branch),
                            ". Resolve the default branch in your terminal and retry."
                        ]))
                    }
                }
                None => {
                    if let Some(existing) =
                        self.projects.iter_mut().find(|item| item.id == project.id)
                    {
                        existing.current_branch.clone_from(&current_branch);
                        existing.branch_status = ProjectBranchStatus::Leading;
                    }
                    // The user asked for the default branch and the folder is already
                    // there: new worktrees branch from it from now on, as if the
                    // checkout had run.
                    self.finish_default_branch_checkout(
                        &project,
                        current_branch,
                        status_op_id,
                        |current_branch, base| crate::engine::WebCheckoutOutcome::AlreadyLeading {
                            current_branch,
                            base,
                        },
                        crate::engine::already_on_default_branch_message,
                    )
                }
            },
            Err(error) => {
                logger::error(&format!(
                    "default branch inspection failed for {}: {error}",
                    project.path
                ));
                if let Some(id) = status_op_id
                    && let Some(op) = self.pending_web_checkout_ops.remove(&id)
                {
                    op.resolve(&crate::engine::WebCheckoutOutcome::InspectFailed { error })
                        .into_reaction()
                } else {
                    EventReaction::Status(StatusUpdate::error(crate::status_text![
                        "Couldn't inspect the default branch for project ",
                        q(project.name),
                        format!(": {}", error)
                    ]))
                }
            }
        }
    }

    fn process_non_default_branch_checkout_completed(
        &mut self,
        action: NonDefaultBranchAction,
        target_branch: String,
        result: Result<(), String>,
        status_op_id: Option<String>,
    ) -> EventReaction {
        if let NonDefaultBranchAction::CheckoutProjectDefault { project } = &action {
            self.end_project_folder_action(&project.path);
        }
        match result {
            Ok(()) => match action {
                NonDefaultBranchAction::AddProject {
                    path,
                    name,
                    leading_branch,
                } => EventReaction::AddProjectAfterBranchCheckout {
                    path,
                    name,
                    target_branch,
                    leading_branch,
                    status_op_id,
                },
                NonDefaultBranchAction::CheckoutProjectDefault { project } => {
                    if let Some(existing) =
                        self.projects.iter_mut().find(|item| item.id == project.id)
                    {
                        existing.current_branch.clone_from(&target_branch);
                        existing.branch_status = ProjectBranchStatus::Leading;
                    }
                    // Checking out the default branch means new worktrees
                    // branch from it, the same rule the add dialog's box uses.
                    self.finish_default_branch_checkout(
                        &project,
                        target_branch,
                        status_op_id,
                        |target_branch, base| crate::engine::WebCheckoutOutcome::Ok {
                            target_branch,
                            base,
                        },
                        crate::engine::checkout_default_branch_message,
                    )
                }
            },
            Err(error) => {
                let path = action.repo_path().to_string();
                logger::error(&format!(
                    "non-default branch checkout failed for {path}: {error}"
                ));
                if let Some(id) = status_op_id {
                    match action {
                        NonDefaultBranchAction::CheckoutProjectDefault { .. } => {
                            if let Some(op) = self.pending_web_checkout_ops.remove(&id) {
                                return op
                                    .resolve(&crate::engine::WebCheckoutOutcome::Failed {
                                        target_branch,
                                        repo_path: path,
                                    })
                                    .into_reaction();
                            }
                        }
                        NonDefaultBranchAction::AddProject { .. } => {
                            if let Some(op) = self.pending_web_add_project_ops.remove(&id) {
                                return op
                                    .resolve(&crate::engine::WebAddProjectOutcome::SwitchFailed {
                                        target_branch,
                                        repo_path: path,
                                    })
                                    .into_reaction();
                            }
                        }
                    }
                }
                EventReaction::Status(StatusUpdate::error(crate::status_text![
                    "Couldn't check out ",
                    q(target_branch),
                    " in ",
                    n(path),
                    ". Resolve in your terminal and retry."
                ]))
            }
        }
    }

    /// Take the project's folder for `action`, or answer why not: an operation
    /// already switching it would race this one's `git switch` and report a false
    /// failure.
    ///
    /// # Errors
    ///
    /// Returns the warning to show when another operation holds the folder.
    pub fn begin_project_folder_action(
        &mut self,
        project_path: &str,
        project_name: &str,
        action: crate::engine::ProjectFolderAction,
    ) -> Result<(), Box<StatusUpdate>> {
        if let Some(running) = self.project_folder_action(project_path) {
            return Err(Box::new(StatusUpdate::warning(
                crate::engine::project_folder_busy_message(project_name, running),
            )));
        }
        self.mark_in_flight(InFlightKey::ProjectFolder {
            path: project_path.to_string(),
            action,
        });
        Ok(())
    }

    /// The operation holding the project folder at `project_path`, if any.
    pub fn project_folder_action(
        &self,
        project_path: &str,
    ) -> Option<crate::engine::ProjectFolderAction> {
        self.in_flight.iter().find_map(|key| match key {
            InFlightKey::ProjectFolder { path, action } if path == project_path => Some(*action),
            _ => None,
        })
    }

    /// Release the project folder at every ending of the operation holding it.
    pub(crate) fn end_project_folder_action(&mut self, project_path: &str) {
        self.in_flight.retain(
            |key| !matches!(key, InFlightKey::ProjectFolder { path, .. } if path == project_path),
        );
    }

    /// The end of a "check out the default branch" that left the folder on
    /// `branch`: make it the project's base, then answer with the web op's final or
    /// the local status. A failed save answers with its sticky error instead.
    fn finish_default_branch_checkout(
        &mut self,
        project: &Project,
        branch: String,
        status_op_id: Option<String>,
        web_outcome: impl FnOnce(
            String,
            crate::engine::ProjectBaseAdoption,
        ) -> crate::engine::WebCheckoutOutcome,
        message: fn(
            &str,
            &str,
            &crate::engine::ProjectBaseAdoption,
        ) -> crate::status_text::StatusText,
    ) -> EventReaction {
        let base = self.adopt_project_base(project, &branch);
        if let Some(id) = status_op_id
            && let Some(op) = self.pending_web_checkout_ops.remove(&id)
        {
            return op.resolve(&web_outcome(branch, base)).into_reaction();
        }
        // STICKY on a failed save: the fix is outside the status line (a full
        // disk, a locked database), and then the checkout has to run again.
        let update = match base.save_failure_message(&project.name, &branch) {
            Some(error) => StatusUpdate::error(error).sticky(),
            None => StatusUpdate::info(message(&project.name, &branch, &base)),
        };
        EventReaction::Status(update)
    }

    /// Make `branch` the base new worktrees of `project` branch from: saved to
    /// SQLite first (never config: the base is derived state), then moved in memory.
    pub(crate) fn adopt_project_base(
        &mut self,
        project: &Project,
        branch: &str,
    ) -> crate::engine::ProjectBaseAdoption {
        let Some(existing) = self.projects.iter_mut().find(|item| item.id == project.id) else {
            return crate::engine::ProjectBaseAdoption::Unchanged;
        };
        if existing.leading_branch.as_deref() == Some(branch) {
            return crate::engine::ProjectBaseAdoption::Unchanged;
        }
        match self
            .session_store
            .update_project_leading_branch(&project.id, branch)
        {
            Ok(()) => {
                existing.leading_branch = Some(branch.to_string());
                crate::engine::ProjectBaseAdoption::Moved
            }
            Err(err) => {
                logger::error(&format!(
                    "failed to save \"{branch}\" as the base branch of project {}: {err:#}",
                    project.id
                ));
                crate::engine::ProjectBaseAdoption::SaveFailed {
                    previous: existing.leading_branch.clone(),
                    reason: format!("{err:#}"),
                }
            }
        }
    }

    fn process_pull_request_resolved(
        &mut self,
        result: Result<ResolvedPullRequest, StatusText>,
        status_op_id: Option<String>,
    ) -> EventReaction {
        match result {
            Ok(pr) => EventReaction::OpenNewAgentPromptForPr {
                pr: Box::new(pr),
                status_op_id,
            },
            Err(message) => {
                if let Some(id) = status_op_id
                    && let Some(op) = self.pending_web_pr_lookup_ops.remove(&id)
                {
                    op.resolve(&crate::engine::WebPrLookupOutcome::Failed { message })
                        .into_reaction()
                } else {
                    EventReaction::Status(StatusUpdate::error(message))
                }
            }
        }
    }

    fn process_pull_request_attach_resolved(
        &mut self,
        session_id: &str,
        result: Result<crate::worker::ResolvedAttachPullRequest, StatusText>,
        status_op_id: Option<String>,
    ) -> EventReaction {
        self.clear_in_flight(&InFlightKey::PrAttach(session_id.to_string()));
        let outcome = self.apply_resolved_pr_attach(session_id, result);
        let attached = matches!(
            outcome,
            crate::engine::PrAttachOutcome::Attached { .. }
                | crate::engine::PrAttachOutcome::Held { .. }
        );
        if let (Some(id), crate::engine::PrAttachOutcome::Held { message }) =
            (&status_op_id, &outcome)
        {
            self.operations.finish_awaiting_as(
                id,
                crate::operations::OperationState::Partial,
                message.message(),
                message.segments(),
                std::time::Instant::now(),
            );
        }
        let final_reaction = if let Some(id) = status_op_id
            && let Some(op) = self.pending_pr_attach_ops.remove(&id)
        {
            op.resolve(&outcome).into_reaction()
        } else {
            match outcome {
                crate::engine::PrAttachOutcome::Attached { message } => {
                    EventReaction::Status(StatusUpdate::info(message))
                }
                crate::engine::PrAttachOutcome::Held { message }
                | crate::engine::PrAttachOutcome::Failed { message } => {
                    EventReaction::Status(StatusUpdate::error(message))
                }
                // No op to resolve and nothing to say: the answer is
                // dropped whole.
                crate::engine::PrAttachOutcome::AgentGone => EventReaction::Nothing,
            }
        };
        if attached {
            EventReaction::Multi(vec![final_reaction, EventReaction::RebuildLeftItems])
        } else {
            final_reaction
        }
    }

    /// Apply a resolved pull-request lookup to `session_id`, discarding answers
    /// for agents that no longer exist.
    fn apply_resolved_pr_attach(
        &mut self,
        session_id: &str,
        result: Result<crate::worker::ResolvedAttachPullRequest, StatusText>,
    ) -> crate::engine::PrAttachOutcome {
        if !self.sessions.iter().any(|session| session.id == session_id) {
            crate::logger::debug(&format!(
                "[gh-integration] discarding a pull-request lookup answer for \
                 session {session_id}, which no longer exists",
            ));
            return crate::engine::PrAttachOutcome::AgentGone;
        }
        let pr = match result {
            Ok(pr) => pr,
            Err(message) => return crate::engine::PrAttachOutcome::Failed { message },
        };
        if let Some(remote) = pr.project_remote.clone() {
            self.record_own_pr_repository(session_id, remote);
        }
        match self.apply_pr_attach(
            session_id,
            &pr.host,
            &pr.owner_repo,
            pr.number,
            &pr.title,
            &pr.state,
            "",
        ) {
            Ok(crate::engine::PrAttachMade::Saved(message)) => {
                crate::engine::PrAttachOutcome::Attached { message }
            }
            Ok(crate::engine::PrAttachMade::Held(message)) => {
                crate::engine::PrAttachOutcome::Held { message }
            }
            Ok(crate::engine::PrAttachMade::NotSaved(message)) => {
                crate::engine::PrAttachOutcome::Failed { message }
            }
            Err(error) => crate::engine::PrAttachOutcome::Failed {
                message: crate::status_text![
                    "Failed to attach PR ",
                    n(format!("#{}", pr.number)),
                    format!(": {:#}", error)
                ],
            },
        }
    }

    fn process_create_agent_progress(
        &self,
        status_op_id: &str,
        message: StatusText,
    ) -> EventReaction {
        match self.pending_create_ops.get(status_op_id) {
            Some(op) => EventReaction::Status(op.progress(message)),
            None => EventReaction::Nothing,
        }
    }

    fn process_create_agent_failed(
        &mut self,
        status_op_id: String,
        message: StatusText,
        attempted_name: Option<String>,
    ) -> EventReaction {
        self.clear_in_flight(&InFlightKey::CreateAgent);
        self.note_create_finished(&status_op_id);
        match self.pending_create_ops.remove(&status_op_id) {
            Some(op) => op
                .resolve(&CreateLaunchOutcome::Failed {
                    message,
                    attempted_name,
                })
                .into_reaction(),
            None => EventReaction::Status(StatusUpdate::error(message).with_key(status_op_id)),
        }
    }

    /// Settle the engine's own state after a working copy came back, and say how it
    /// went: the folder verdict is re-asked because it went stale, a branch dux
    /// minted again from the source branch is recorded as dux's, and the final's
    /// last sentence is about the tabs running now, so the op resolves here.
    fn process_working_copy_recreated(
        &mut self,
        session_id: &str,
        identity: Option<crate::leftover_folders::FolderIdentity>,
        outcome: Result<crate::working_copy::RecreatedBranch, String>,
        finished: Instant,
    ) -> EventReaction {
        // Recorded before the recreate lets go of the folder, so a removal waiting for it
        // finds the folder it made.
        if outcome.is_ok() {
            self.record_recreated_worktree(session_id, identity);
        }
        self.clear_in_flight(&InFlightKey::RecreateWorkingCopy(session_id.to_string()));
        // A checkout that succeeded is a look that found the folder there when it ended, so
        // the verdict that gated the recreate does not refuse what follows its success.
        if outcome.is_ok() {
            self.record_managed_worktree_status(
                session_id,
                crate::git::FolderRepoStatus::WorkingRepo,
                finished,
            );
        }
        // The copy may be back, so re-ask the folder verdict that gated the
        // recreate, the pollers and the changes panel; its answer can overrule the
        // checkout's. Asked after a failure too: it re-confirms what the refusal was about.
        self.spawn_folder_repo_probe(session_id);
        self.spawn_checkout_repository_read(session_id);
        // Only the source-branch arm mints a branch: one rebuilt from the remote
        // still exists there, and a local copy of somebody else's branch is not
        // dux's to force-delete.
        if matches!(
            outcome,
            Ok(crate::working_copy::RecreatedBranch::RecreatedFrom(_))
        ) {
            self.record_branch_minted_by_recreate(session_id);
        }
        let Some(pending) = self.pending_recreate_ops.remove(session_id) else {
            // No op means no spinner is waiting on this checkout, which only a
            // synthesised completion reaches. There is nothing to answer.
            return EventReaction::Nothing;
        };
        // The copy being back is done whatever the restart after it does, so a
        // tab needing attention leaves the record partly done, not failed.
        if outcome.is_ok()
            && let Some(worktree) = self
                .session_by_id(session_id)
                .and_then(AgentSession::managed_worktree)
        {
            self.operations.note(
                pending.op.id(),
                &crate::operations::OperationNotes {
                    parts: vec![crate::operations::OperationPart {
                        part: crate::operations::PartKind::Worktree,
                        subject: worktree.to_string(),
                        outcome: crate::operations::PartOutcome::Recreated,
                        reason: None,
                    }],
                    ..Default::default()
                },
            );
        }
        self.settle_recreate(session_id, pending, outcome)
    }

    /// Record that the working copy of `session_id` was recreated on its worktree's record,
    /// with `identity`, its folder's as the worker read it. A failure is logged.
    fn record_recreated_worktree(
        &self,
        session_id: &str,
        identity: Option<crate::leftover_folders::FolderIdentity>,
    ) {
        let recorded = self
            .session_store
            .agent_worktree_record(session_id)
            .and_then(|record| match record {
                Some(record) => self
                    .session_store
                    .worktree_record_recreated(record, identity),
                None => Ok(()),
            });
        if let Err(err) = recorded {
            logger::warn(&format!(
                "could not record that the working copy of agent {session_id} was recreated: \
                 {err:#}"
            ));
        }
    }

    /// Record that the branch under this agent is one dux minted, in the record
    /// and in the store.
    fn record_branch_minted_by_recreate(&mut self, session_id: &str) {
        let Some(session) = self.sessions.iter_mut().find(|s| s.id == session_id) else {
            return;
        };
        let Some(managed) = session.workspace.as_managed_mut() else {
            return;
        };
        managed.branch_provenance = crate::model::BranchProvenance::CreatedByDux;
        managed.initial_branch = managed.branch_name.clone();
        let branch_name = managed.branch_name.clone();
        if let Err(err) = self
            .session_store
            .record_branch_minted_by_recreate(session_id, &branch_name)
        {
            crate::logger::error(&format!(
                "failed to record that dux minted branch {branch_name} for agent {session_id}: \
                 {err:#}"
            ));
        }
        self.refresh_branch_history(session_id);
    }

    /// Branch sync's answer to whether a branch is checked out in an agent's
    /// worktree. An agent that has gone since the pass read it is ignored.
    fn process_branch_checkout_changed(
        &mut self,
        session_id: String,
        checkout: crate::worker::BranchCheckout,
    ) {
        match checkout {
            crate::worker::BranchCheckout::OnBranch => {
                self.no_branch_checked_out.remove(&session_id);
            }
            crate::worker::BranchCheckout::NoBranch => {
                if self.sessions.iter().any(|session| session.id == session_id) {
                    self.no_branch_checked_out.insert(session_id);
                }
            }
        }
    }

    fn process_folder_repo_status_ready(
        &mut self,
        session_id: &str,
        status: crate::git::FolderRepoStatus,
        looked: std::time::Instant,
    ) -> EventReaction {
        let changed = self.apply_folder_repo_status(session_id, status, looked);
        if !changed || self.watched_session_id.as_deref() != Some(session_id) {
            return EventReaction::Nothing;
        }
        EventReaction::ClampFilesCursor
    }

    /// Store the repository a checkout's `origin` named, or forget it when there is
    /// none, and redraw the agent list when that changed. Dropped for a deleted agent.
    fn process_checkout_repository_read(
        &mut self,
        session_id: &str,
        remote: Option<crate::git::GitHubRemote>,
    ) -> EventReaction {
        if !self.sessions.iter().any(|session| session.id == session_id) {
            return EventReaction::Nothing;
        }
        if self.checkout_repos.get(session_id) == remote.as_ref() {
            return EventReaction::Nothing;
        }
        match remote {
            Some(remote) => self.checkout_repos.insert(session_id.to_string(), remote),
            None => self.checkout_repos.remove(session_id),
        };
        *self.pr_revision.entry(session_id.to_string()).or_default() += 1;
        EventReaction::RebuildLeftItems
    }

    /// Apply engine mutations for a worker event and return any view reaction.
    /// The engine never mutates view state directly.
    #[expect(
        clippy::too_many_lines,
        reason = "one short arm per WorkerEvent variant, each handing the event's fields to the handler that applies it"
    )]
    pub fn process_worker_event(&mut self, event: WorkerEvent) -> EventReaction {
        let _quiet = crate::folder_wait::ask_nothing();
        match event {
            WorkerEvent::CommandWorkerStarted(status) | WorkerEvent::PollerStatus(status) => {
                EventReaction::Status(status)
            }
            WorkerEvent::PollerStatusWithdrawn(key) => EventReaction::ClearStatus(key),
            WorkerEvent::SayOnce { name, sentence } => {
                self.say_once(&name, super::conversations::SaidMark::Database, sentence);
                EventReaction::Nothing
            }
            WorkerEvent::WarnThisRun { name, sentence } => {
                self.warn_this_run(&name, sentence);
                EventReaction::Nothing
            }
            WorkerEvent::BranchCheckoutChanged {
                session_id,
                checkout,
            } => {
                self.process_branch_checkout_changed(session_id, checkout);
                EventReaction::Nothing
            }
            WorkerEvent::WorkingCopyRecreated {
                session_id,
                identity,
                outcome,
                finished,
            } => self.process_working_copy_recreated(&session_id, identity, outcome, finished),
            WorkerEvent::CreateAgentProgress {
                status_op_id,
                message,
            } => self.process_create_agent_progress(&status_op_id, message),
            WorkerEvent::CreateAgentFailed {
                status_op_id,
                message,
                attempted_name,
            } => self.process_create_agent_failed(status_op_id, message, attempted_name),
            WorkerEvent::AgentLaunchReady(boxed) => {
                let tab_id = boxed.request.tab_id.clone();
                let start = boxed.request.plan.start.clone();
                let missing_notice = Self::missing_provider_launch_notice(&boxed.request);
                let (outcome, create_final) = self.process_agent_launch_ready(*boxed);
                self.note_restart_launch_answer(&tab_id, &start, None);
                let missing_active = !matches!(outcome.view, AgentLaunchReadyView::SessionMissing);
                let mut reaction = Self::launch_view_with_final(
                    EventReaction::AgentLaunchReadyView(Box::new(outcome)),
                    create_final,
                );
                if missing_active && let Some(notice) = missing_notice {
                    logger::warn(&notice.to_string());
                    reaction = Self::combine_reactions(
                        reaction,
                        EventReaction::Status(StatusUpdate::warning(notice)),
                    );
                }
                reaction
            }
            WorkerEvent::AgentLaunchFailed(boxed) => {
                let tab_id = boxed.request.tab_id.clone();
                let start = boxed.request.plan.start.clone();
                let error = boxed.message.clone();
                let missing_notice = Self::missing_provider_launch_notice(&boxed.request);
                let (outcome, create_final) = self.process_agent_launch_failed(*boxed);
                self.note_restart_launch_answer(&tab_id, &start, Some(&error));
                let missing_active = !matches!(outcome, AgentLaunchFailedOutcome::Silent);
                let mut reaction = Self::launch_view_with_final(
                    EventReaction::AgentLaunchFailedView(Box::new(outcome)),
                    create_final,
                );
                if missing_active && let Some(notice) = missing_notice {
                    logger::warn(&notice.to_string());
                    reaction = Self::combine_reactions(
                        EventReaction::Status(StatusUpdate::warning(notice)),
                        reaction,
                    );
                }
                reaction
            }
            WorkerEvent::ChangedFilesReady {
                outcome,
                worktree,
                read,
            } => self.process_changed_files_ready(outcome, &worktree, read),
            WorkerEvent::FolderRepoStatusReady {
                session_id,
                status,
                looked,
                probe,
            } => {
                // A verdict for an agent that is gone leaves nothing behind.
                if self.session_by_id(&session_id).is_none() {
                    self.clear_in_flight(&InFlightKey::FolderRepoProbe(session_id));
                    return EventReaction::Nothing;
                }
                if let Some(token) = probe {
                    let answered = self.folder_looks.probe_answered(&session_id, token);
                    if answered.ends_probe {
                        self.clear_in_flight(&InFlightKey::FolderRepoProbe(session_id.clone()));
                    }
                    if answered.probe_again {
                        self.spawn_folder_repo_probe(&session_id);
                    }
                }
                // A look that began before the one behind the verdict held
                // says nothing newer about the folder.
                if !self.folder_looks.is_newest(&session_id, looked) {
                    return EventReaction::Nothing;
                }
                // A look that finds the folder gone ends what was known of
                // where it led.
                let gone = (status == crate::git::FolderRepoStatus::Missing)
                    .then(|| self.session_by_id(&session_id))
                    .flatten()
                    .map(|session| session.directory().to_string());
                if let Some(written) = &gone {
                    crate::folder_wait::note_gone(std::path::Path::new(written));
                    self.learn_real_folder(written.clone(), super::FolderLead::NoSuchFolder);
                }
                let reaction = self.process_folder_repo_status_ready(&session_id, status, looked);
                if gone.is_some() {
                    self.with_parked_launches_dispatched(reaction)
                } else {
                    reaction
                }
            }
            WorkerEvent::RealFolderFound { written, lead } => {
                self.learn_real_folder(written, lead);
                // A launch that waited for this answer is decided now.
                self.with_parked_launches_dispatched(EventReaction::Nothing)
            }
            WorkerEvent::WaitingStartsDue => {
                self.with_parked_launches_dispatched(EventReaction::Nothing)
            }
            WorkerEvent::WatchedFolderBack { session_id } => {
                if self.folder_repo_status(&session_id) == crate::git::FolderRepoStatus::Missing {
                    self.spawn_folder_repo_probe(&session_id);
                }
                EventReaction::Nothing
            }
            WorkerEvent::StartFolderAnswered(answer) => self.start_folder_answered(answer),
            WorkerEvent::CheckoutRepositoryRead { session_id, remote } => {
                self.process_checkout_repository_read(&session_id, remote)
            }
            WorkerEvent::StatusOpCompleted { resolved } => resolved.into_reaction(),
            WorkerEvent::StopProgramsSettled(settled) => {
                EventReaction::StopProgramsSettled(settled)
            }
            WorkerEvent::ConfigSaveStalled { key } => self.stall_late_config_save(&key),
            WorkerEvent::ConfigSaveEnded { key, result } => {
                self.finish_late_config_save(&key, &result)
            }
            WorkerEvent::WorktreeFilesChanged => EventReaction::ReloadChangedFiles,
            WorkerEvent::PullCompleted {
                repo_path,
                target,
                result,
                status,
            } => self.process_pull_completed(repo_path, &target, &result, status),
            WorkerEvent::ClipboardCopyCompleted {
                label: _,
                result: _,
                status,
            } => {
                // The user-facing message was resolved at the call site by the
                // clipboard StatusOp and rides in `status`.
                status.into_reaction()
            }
            WorkerEvent::BranchRenameCompleted {
                session_id,
                new_branch,
                previous_title,
                result,
                status,
            } => self.process_branch_rename_completed(
                &session_id,
                &new_branch,
                previous_title,
                &result,
                status,
            ),
            WorkerEvent::BranchSyncReady(updates) => self.process_branch_sync_ready(updates),
            WorkerEvent::WorktreeVerdicts(verdicts) => {
                let mut changed = false;
                for session_id in &verdicts.replaced {
                    changed |= self.learn_worktree_replaced(session_id);
                }
                for session_id in &verdicts.returned {
                    changed |= self.learn_worktree_returned(session_id);
                }
                if changed {
                    EventReaction::RebuildLeftItems
                } else {
                    EventReaction::Nothing
                }
            }
            WorkerEvent::GhStatusChecked {
                generation,
                outcome,
            } => self.process_gh_status_checked(generation, outcome),
            WorkerEvent::ProviderCommandsChecked {
                generation,
                found,
                recognised,
            } => self.process_provider_commands_checked(generation, found, recognised),
            WorkerEvent::CodexTitleRead {
                tab_id,
                launch_id,
                seq,
                at_ms,
                outcome,
                approved,
            } => self.process_codex_title_read(&tab_id, launch_id, seq, at_ms, outcome, approved),
            WorkerEvent::CodexSettled {
                tab_id,
                provider,
                look,
                settled,
            } => self.process_codex_settled(&tab_id, &provider, look, settled),
            WorkerEvent::PrStatusReady(results) => self.process_pr_status_ready(results),
            WorkerEvent::PrCheckOwedDue(session_id) => {
                self.retry_owed_branch_check(&session_id);
                EventReaction::Nothing
            }
            WorkerEvent::PrCheckAborted(session_id) => {
                // The one-shot check worker panicked; clear its guard so the next
                // trigger can retry. The badge is left untouched.
                self.clear_in_flight(&InFlightKey::PrCheck(session_id.clone()));
                self.start_waiting_pr_refresh(&session_id);
                self.retry_owed_branch_check(&session_id);
                EventReaction::Nothing
            }
            WorkerEvent::PullRequestsRefreshed {
                session_id,
                result,
                failure,
            } => self.process_pull_requests_refreshed(&session_id, result, failure),
            WorkerEvent::PullRequestReferenceResolved { .. } => {
                // The requesting surface consumes PR resolution directly because
                // it alone decides which screen the result opens.
                EventReaction::Nothing
            }
            WorkerEvent::PullRequestResolved {
                result,
                status_op_id,
            } => self.process_pull_request_resolved(result, status_op_id),
            WorkerEvent::PullRequestAttachResolved {
                session_id,
                result,
                status_op_id,
            } => self.process_pull_request_attach_resolved(&session_id, result, status_op_id),
            WorkerEvent::BrowserEntriesReady { dir, entries } => {
                EventReaction::BrowserEntriesArrived { dir, entries }
            }
            WorkerEvent::ProjectWorktreesReady {
                project_id,
                result,
                status_op_id,
            } => EventReaction::ProjectWorktreesArrived {
                project_id,
                result,
                status_op_id,
            },
            WorkerEvent::ManageableWorktreesReady {
                project_id,
                result,
                leftovers,
                others,
                status_op_id,
            } => EventReaction::ManageableWorktreesArrived {
                project_id,
                result,
                leftovers,
                others,
                status_op_id,
            },
            WorkerEvent::WorktreeRemoveCompleted {
                session_id,
                result,
                kept_reason,
            } => self.process_worktree_remove_completed(session_id, result, kept_reason.as_ref()),
            WorkerEvent::WorktreeRemoveWaiting {
                session_id,
                waiting_for,
            } => self.process_worktree_remove_waiting(session_id, &waiting_for),
            WorkerEvent::ProjectDeletionContinue { project_id } => {
                self.process_project_deletion_continue(&project_id)
            }
            WorkerEvent::WorktreeMountsChecked { subject, refusal } => {
                self.process_worktree_mounts_checked(&subject, refusal)
            }
            WorkerEvent::ResourceStatsReady(stats, was_baseline) => {
                self.clear_in_flight(&InFlightKey::ResourceStats);
                EventReaction::ResourceStatsArrived(stats, was_baseline)
            }
            WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action,
                target_branch,
                result,
                status_op_id,
            } => self.process_non_default_branch_checkout_completed(
                action,
                target_branch,
                result,
                status_op_id,
            ),
            WorkerEvent::InitialCommitCreated {
                add,
                result,
                status_op_id,
            } => self.process_initial_commit_created(add, result, status_op_id),
            WorkerEvent::RepositoryCloned {
                status_op_id,
                path,
                agent_name,
                repository_key,
                mode,
                result,
            } => self.process_repository_cloned(
                status_op_id,
                path,
                agent_name,
                repository_key,
                mode,
                result,
            ),
            WorkerEvent::CreateAgentBranchInspected {
                project,
                result,
                // The TUI resolves its keyed busy in `drain_events` (the op is
                // App-side); the engine keeps its unkeyed `Status`/view reactions.
                status_op_id: _,
            } => self.process_create_agent_branch_inspected(project, result),
            WorkerEvent::ProjectBranchStatusReady { project_id, result } => {
                self.process_project_branch_status_ready(&project_id, result)
            }
            WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project,
                result,
                status_op_id,
            } => self.process_checkout_project_default_branch_inspected(
                project,
                result,
                status_op_id,
            ),
            WorkerEvent::ProjectBaseBranchChanged {
                project,
                branch,
                result,
                status_op_id,
            } => self.process_project_base_branch_changed(&project, branch, result, status_op_id),
            WorkerEvent::ConfigReloadReady(result) => self.process_config_reload_ready(*result),
            WorkerEvent::ProjectPersistenceCompleted {
                action,
                result,
                status_op_id,
            } => {
                let outcome =
                    self.process_project_persistence_completed(action, result, status_op_id);
                EventReaction::ProjectPersistenceOutcome(Box::new(outcome))
            }
            WorkerEvent::StartupCommandLogsLoaded {
                scope_label,
                result,
            } => match result {
                Ok(listing) => EventReaction::StartupLogsArrived {
                    scope_label,
                    listing,
                },
                Err(err) => EventReaction::Status(StatusUpdate::error(crate::status_text![
                    "Could not read startup command logs for ",
                    scope_label,
                    ": ",
                    err,
                ])),
            },
            WorkerEvent::StartupCommandLogContentLoaded { path, result } => {
                EventReaction::StartupLogContentArrived { path, result }
            }
            WorkerEvent::ServerFlipPreflightReady {
                result,
                warning,
                startup,
            } => {
                // No engine domain state to mutate: the listeners and the flip
                // are TUI concerns. Hand them straight to the App.
                EventReaction::ServerFlipPreflightReady {
                    result,
                    warning,
                    startup,
                }
            }
            WorkerEvent::BackgroundServerPreflightReady {
                result,
                warning,
                startup,
            } => {
                // Same story: the listeners belong to whoever asked to serve.
                EventReaction::BackgroundServerPreflightReady {
                    result,
                    warning,
                    startup,
                }
            }
            WorkerEvent::TailscaleModeApplied { mode, outcome } => {
                EventReaction::TailscaleModeApplied { mode, outcome }
            }
        }
    }
}

/// What applying one check's result for one agent did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PrStatusApplied {
    /// The agent still exists, so the result was applied.
    pub(crate) current: bool,
    /// Something the agent shows changed.
    pub(crate) changed: bool,
    /// What the next cycle's plan reads moved: when a branch or a row was
    /// last asked, which decides what the next cycle asks.
    pub(crate) plan_stale: bool,
}

/// What applying one agent's sync answers changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrSyncApplied {
    /// No row was touched.
    Nothing,
    /// Only when GitHub last answered moved, which nothing shows but the
    /// next cycle's plan reads.
    Bookkeeping,
    /// Something an agent shows changed.
    Shown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProviderCommandConfig;
    use crate::engine::test_support::{
        git, sample_project, sample_session, sample_tab, test_engine,
    };
    use crate::model::{
        GhStatus, PrInfo, PrState, ProjectBranchStatus, ProviderKind, SessionStatus,
    };
    use crate::worker::{
        AgentLaunchFailedData, AgentLaunchKind, AgentLaunchRequest, CreateAgentRequest, PullTarget,
        WorkerEvent,
    };
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[test]
    fn clearing_a_finished_removal_leaves_a_tab_another_writer_is_moving_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).unwrap();
        let mut session = sample_session("s1", "p1", "feat/x");
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store
            .insert_agent_tab(&sample_tab("t2", "s1", "codex", 1))
            .unwrap();
        // Mid-change on the engine's connection: the first tab's row is gone
        // and its pointer has not moved yet.
        store.delete_agent_tab("slot-1").unwrap();

        forget_pending_removal_in(&db, "s1", None);

        let stored = store.load_sessions().unwrap();
        assert_eq!(stored[0].slot_tab_id, "slot-1");
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 1);
    }

    #[test]
    fn finish_delete_session_unknown_id_returns_none() {
        let (mut engine, _tmp) = test_engine();
        assert!(engine.finish_delete_session("missing").unwrap().is_none());
    }

    #[test]
    fn finish_delete_session_removes_session_and_returns_outcome() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project.clone());
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session.clone());

        let outcome = engine
            .finish_delete_session("s1")
            .unwrap()
            .expect("outcome");
        assert!(engine.sessions.is_empty());
        assert!(!engine.providers.contains_key(TabIdRef::new("s1")));
        assert_eq!(outcome.session.id, "s1");
        assert_eq!(outcome.project.as_ref().map(|p| p.id.as_str()), Some("p1"));
        assert!(!outcome.other_sessions_on_worktree);
        assert!(!outcome.project_still_has_sessions);
    }

    #[test]
    fn finish_delete_session_clears_every_tab_and_drops_support_rows() {
        use std::time::Instant;
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        // An extra tab of s1 with runtime state spread across the maps, plus a
        // session-slot tab activity stamp.
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .running_provider_pins
            .insert(TabId::new("tab-2"), ProviderKind::new("codex"));
        engine
            .pty_activity
            .insert("tab-2".to_string(), Instant::now());
        engine.pty_input.insert("tab-2".to_string(), Instant::now());
        engine.pty_used.insert("tab-2".to_string());
        // `pty_pointer` is asserted below alongside the others because its field
        // doc claims it is cleared wherever `pty_activity` is, and a claim
        // nothing pins is a claim that quietly stops being true.
        engine.note_pty_pointer("tab-2", crate::pty::PointerReport::Wheel);
        engine
            .resume_fallback_candidates
            .insert(TabId::new("tab-2"), Instant::now());
        engine
            .pty_activity
            .insert("s1-slot".to_string(), Instant::now());
        engine.note_pty_pointer("s1-slot", crate::pty::PointerReport::Wheel);

        engine
            .finish_delete_session("s1")
            .unwrap()
            .expect("outcome");

        // Every tab's runtime state is gone (Main AND Support), and the
        // extra-tab record is dropped from the in-memory map.
        for key in ["s1-slot", "tab-2"] {
            assert!(!engine.pty_activity.contains_key(key));
            assert!(!engine.pty_input.contains_key(key));
            assert!(!engine.pty_pointer.contains_key(key));
            assert!(!engine.pty_used.contains(key));
            assert!(
                !engine
                    .running_provider_pins
                    .contains_key(TabIdRef::new(key))
            );
            assert!(
                !engine
                    .resume_fallback_candidates
                    .contains_key(TabIdRef::new(key))
            );
        }
        assert!(engine.agent_tabs.is_empty());
    }

    #[test]
    fn a_delete_clears_closing_flag_when_worktree_removal_fails() {
        // A failed worktree removal must still clear `closing_sessions`, so a
        // later agent on the same id is not barred from creating tabs.
        let (mut engine, tmp) = test_engine();
        // A real (existing) worktree dir under a NON-git project: `git -C <proj>
        // worktree remove` fails, and because the path exists on disk
        // `remove_worktree` returns Err instead of the "already gone" Ok path.
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        engine
            .projects
            .push(sample_project("p1", proj.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let result = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        );

        assert!(
            result.is_err(),
            "removing a worktree from a non-git project must fail"
        );
        assert!(
            !engine.closing_sessions.contains("s1"),
            "closing_sessions must be cleared after a failed worktree removal"
        );
        assert!(!engine.pending_deletions.contains("s1"));
    }

    /// End to end through the engine and a REAL repo: an agent dux made a
    /// branch for switches onto a branch of its own making, and is deleted with
    /// its worktree by a caller nobody asked (the cascade's shape). The branch
    /// dux made goes, so recreating the agent under its old name does not hit
    /// "branch already exists"; the one it moved to is kept, because git cannot
    /// prove dux made it.
    #[test]
    fn an_unasked_delete_of_a_drifted_agent_removes_its_birth_branch_and_keeps_the_one_it_moved_to()
    {
        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);

        let worktree = tmp.path().join("wt-born-here");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "born-here",
                worktree.to_str().unwrap(),
            ],
        );
        // The drift: the user switches the worktree onto a new branch, and the
        // branch-sync poller rewrites `branch_name` to follow it.
        git(&worktree, &["switch", "-c", "drifted"]);

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "drifted");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "born-here".to_string();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        // Created the way a create records it: with the identity of the ref
        // dux made.
        let seen = crate::branch_history::identities_of(&repo, vec!["born-here".to_string()])
            .pop()
            .filter(|seen| seen.identity.is_some())
            .expect("the minted branch has a creation entry");
        engine
            .session_store
            .create_session_with_birth(&session, Some(&seen))
            .unwrap();
        engine.sessions.push(session);

        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        )
        .unwrap()
        .expect("the delete should have run");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: crate::engine::RemovedBranches::Outcomes(vec![
                    crate::branch_history::BranchOutcome {
                        role: crate::branch_history::BranchRole::Current,
                        name: "drifted".to_string(),
                        fate: crate::branch_history::BranchFate::Kept(
                            crate::branch_history::KeptBecause::NobodyAsked
                        ),
                    },
                    crate::branch_history::BranchOutcome {
                        role: crate::branch_history::BranchRole::Other,
                        name: "born-here".to_string(),
                        fate: crate::branch_history::BranchFate::Deleted,
                    },
                ]),
            },
            "both branches must be reported so the status line can name them"
        );
        let listed = crate::test_git::fixture_git()
            .args(["-C", repo.to_str().unwrap(), "branch", "--list"])
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&listed.stdout);
        assert!(
            branches.contains("drifted"),
            "nobody was asked, and dux did not make the branch it moved to: {branches}"
        );
        assert!(
            !branches.contains("born-here"),
            "the branch dux made for the agent must be gone, or recreating it \
             fails with \"branch already exists\": {branches}"
        );
    }

    /// An adopted worktree's source branch is the agent's own branch, so it is
    /// not protected from the agent's own delete; the branch an agent was made
    /// from still is, even after the agent once checked it out.
    #[test]
    fn an_adopted_agents_own_branch_is_not_protected_from_its_delete() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "adopted");
        {
            let managed = session.workspace.as_managed_mut().expect("managed");
            managed.source_branch = "adopted".to_string();
            managed.branch_provenance = crate::model::BranchProvenance::Adopted;
        }
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session.clone());
        let managed = session.workspace.as_managed().expect("managed");
        assert!(
            !engine
                .protected_branches(managed)
                .contains(&"adopted".to_string())
        );
        // An agent dux made from `release-1.2` that once checked it out: the
        // visit does not make it the agent's, so it stays protected.
        let mut made = managed.clone();
        made.source_branch = "release-1.2".to_string();
        made.branch_provenance = crate::model::BranchProvenance::CreatedByDux;
        engine
            .session_store
            .record_branches_seen(
                "s1",
                &[crate::branch_history::SeenBranch {
                    name: "release-1.2".to_string(),
                    identity: None,
                    tip: None,
                }],
            )
            .unwrap();
        assert!(
            engine
                .protected_branches(&made)
                .contains(&"release-1.2".to_string())
        );
    }

    /// The same for an agent recorded before identities were (a legacy row,
    /// as an upgrade leaves it): its birth branch's own creation entry is from
    /// the moment the agent was created, which proves dux made it, so it goes
    /// though the worktree moved off it before the upgrade.
    #[test]
    fn deleting_an_agent_whose_branch_drifted_removes_the_branch_it_was_born_on() {
        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);

        let worktree = tmp.path().join("wt-born-here");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-b",
                "born-here",
                worktree.to_str().unwrap(),
            ],
        );
        // The drift: the user switches the worktree onto a new branch, and the
        // branch-sync poller rewrites `branch_name` to follow it.
        git(&worktree, &["switch", "-c", "drifted"]);

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "drifted");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "born-here".to_string();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        // Recorded as an older dux recorded it: no identity for the birth row.
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        )
        .unwrap()
        .expect("the delete should have run");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: crate::engine::RemovedBranches::Outcomes(vec![
                    crate::branch_history::BranchOutcome {
                        role: crate::branch_history::BranchRole::Current,
                        name: "drifted".to_string(),
                        fate: crate::branch_history::BranchFate::Kept(
                            crate::branch_history::KeptBecause::NobodyAsked
                        ),
                    },
                    crate::branch_history::BranchOutcome {
                        role: crate::branch_history::BranchRole::Other,
                        name: "born-here".to_string(),
                        fate: crate::branch_history::BranchFate::Deleted,
                    },
                ]),
            },
            "both branches must be reported so the status line can name them"
        );
        let listed = crate::test_git::fixture_git()
            .args(["-C", repo.to_str().unwrap(), "branch", "--list"])
            .output()
            .unwrap();
        let branches = String::from_utf8_lossy(&listed.stdout);
        assert!(
            branches.contains("drifted"),
            "nobody was asked, and dux did not make the branch it moved to: {branches}"
        );
        assert!(
            !branches.contains("born-here"),
            "the branch dux made for the agent must be gone, or recreating it \
             fails with \"branch already exists\": {branches}"
        );
    }

    /// A caller that predates the two boxes and ticks its single answer gets
    /// what such a caller always got: the branch the worktree is on and the one
    /// the agent was born on, and nothing else. The names come from
    /// `warned_branches`, and the deletions are the difference between the
    /// repository's branches before and after.
    #[test]
    fn a_drifted_delete_with_the_older_answer_removes_exactly_its_two_branches() {
        fn branches(repo: &std::path::Path) -> std::collections::BTreeSet<String> {
            let out = crate::test_git::fixture_git()
                .args([
                    "-C",
                    repo.to_str().unwrap(),
                    "for-each-ref",
                    "--format=%(refname:strip=2)",
                    "refs/heads/",
                ])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(std::string::ToString::to_string)
                .collect()
        }

        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);
        // A branch the user already had, which the agent attached to.
        git(&repo, &["branch", "develop"]);
        let worktree = tmp.path().join("wt-develop");
        git(
            &repo,
            &["worktree", "add", worktree.to_str().unwrap(), "develop"],
        );
        // The drift: work continues on a new branch made inside the worktree.
        git(&worktree, &["switch", "-c", "develop-next"]);

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "develop-next");
        {
            let managed = session
                .workspace
                .as_managed_mut()
                .expect("managed test session");
            managed.initial_branch = "develop".to_string();
            managed.worktree_path = worktree.to_str().unwrap().to_string();
            managed.branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        }
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let named: std::collections::BTreeSet<String> = engine
            .branch_delete_inputs("s1")
            .expect("a managed agent with a project has branch inputs")
            .warned_branches()
            .into_iter()
            .map(std::string::ToString::to_string)
            .collect();
        let before = branches(&repo);

        crate::engine::test_support::record_agents_worktrees(&engine);
        crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            Some(true),
        )
        .unwrap()
        .expect("the delete should have run");

        let gone: std::collections::BTreeSet<String> =
            before.difference(&branches(&repo)).cloned().collect();
        assert_eq!(
            gone, named,
            "the delete must remove exactly the branches the dialog asked about"
        );
        assert!(
            gone.contains("develop-next") && gone.contains("develop"),
            "the drifted case is the one being pinned: {gone:?}"
        );
    }

    /// A repo on `main` with one commit, plus the named extra branches.
    #[cfg(test)]
    fn repo_with_branches(root: &std::path::Path, branches: &[&str]) -> std::path::PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("f.txt"), "hi").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "init"]);
        for branch in branches {
            git(&repo, &["branch", branch]);
        }
        repo
    }

    /// Attach a worktree at `repo/../wt-<branch>` to an EXISTING branch, the way
    /// the attach create arm does.
    #[cfg(test)]
    fn attach_worktree(repo: &std::path::Path, branch: &str) -> std::path::PathBuf {
        let worktree = repo.parent().unwrap().join(format!("wt-{branch}"));
        let out = crate::test_git::fixture_git()
            .args(["worktree", "add", worktree.to_str().unwrap(), branch])
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "worktree add failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        worktree
    }

    #[cfg(test)]
    fn branch_list(repo: &std::path::Path) -> String {
        let out = crate::test_git::fixture_git()
            .args(["-C", repo.to_str().unwrap(), "branch", "--list"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[test]
    fn deleting_an_attached_agent_removes_the_worktree_and_keeps_the_branch() {
        // The whole point: `develop` existed before the agent, so the checkbox
        // takes the worktree and nothing else.
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["develop"]);
        let worktree = attach_worktree(&repo, "develop");

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "develop");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        )
        .unwrap()
        .expect("the delete should have run");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: current_only("develop", not_duxs("attached")),
            },
            "nothing was deleted, so the outcome must not carry a deletion report"
        );
        assert!(!worktree.exists(), "the worktree must be gone");
        let branches = branch_list(&repo);
        assert!(
            branches.contains("develop"),
            "a branch that existed before the agent must survive it: {branches}"
        );
    }

    /// What a removal reports about its one current branch.
    fn current_only(name: &str, fate: crate::branch_history::BranchFate) -> RemovedBranches {
        RemovedBranches::Outcomes(vec![crate::branch_history::BranchOutcome {
            role: crate::branch_history::BranchRole::Current,
            name: name.to_string(),
            fate,
        }])
    }

    fn not_duxs(provenance: &str) -> crate::branch_history::BranchFate {
        crate::branch_history::BranchFate::Kept(crate::branch_history::KeptBecause::NotDuxs {
            provenance: provenance.to_string(),
        })
    }

    /// The new capability: a ticked "also delete the branch" box removes a
    /// branch that predates the agent. Nothing else in the app can do this once
    /// the worktree is gone, which is why the box exists.
    #[test]
    fn a_ticked_branch_box_deletes_a_branch_that_predates_the_agent() {
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["develop"]);
        let worktree = attach_worktree(&repo, "develop");

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "develop");
        {
            let managed = session
                .workspace
                .as_managed_mut()
                .expect("managed test session");
            managed.branch_provenance = crate::model::BranchProvenance::AttachedExisting;
            managed.worktree_path = worktree.to_str().unwrap().to_string();
        }
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            Some(true),
        )
        .unwrap()
        .expect("the delete should have run");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: current_only("develop", crate::branch_history::BranchFate::Deleted),
            },
            "an explicit yes must produce a deletion report"
        );
        let branches = branch_list(&repo);
        assert!(
            !branches.contains("develop"),
            "the user ticked the box that named this branch: {branches}"
        );
    }

    /// The mirror, and the reason the box is a control rather than a label: it
    /// spares a branch dux created and would otherwise have deleted unasked.
    #[test]
    fn an_unticked_branch_box_spares_a_branch_dux_created() {
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["dux-made"]);
        let worktree = attach_worktree(&repo, "dux-made");

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut session = sample_session("s1", "p1", "dux-made");
        {
            let managed = session
                .workspace
                .as_managed_mut()
                .expect("managed test session");
            managed.branch_provenance = crate::model::BranchProvenance::CreatedByDux;
            managed.worktree_path = worktree.to_str().unwrap().to_string();
        }
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            Some(false),
        )
        .unwrap()
        .expect("the delete should have run");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: current_only(
                    "dux-made",
                    crate::branch_history::BranchFate::Kept(
                        crate::branch_history::KeptBecause::UserDeclined
                    ),
                ),
            },
            "the status line must say the user declined, not invent a provenance excuse"
        );
        assert!(!worktree.exists(), "the worktree must still be gone");
        let branches = branch_list(&repo);
        assert!(
            branches.contains("dux-made"),
            "the user unticked the box, so the branch stays: {branches}"
        );
    }

    /// A standalone agent has no branch and no worktree, and the refusal for a
    /// directory-removing delete stays loud whatever the branch box says. The
    /// branch answer cannot smuggle a removal past it.
    #[test]
    fn a_branch_answer_does_not_soften_the_standalone_refusal() {
        let (mut engine, tmp) = test_engine();
        let folder = tmp.path().join("mine");
        std::fs::create_dir_all(&folder).unwrap();
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                folder.to_str().unwrap(),
            ));

        for answer in [None, Some(true), Some(false)] {
            let Err(err) = crate::engine::test_support::delete_through_pipeline(
                &mut engine,
                "sa1",
                crate::engine::WorktreeOnDelete::Remove,
                answer,
            ) else {
                panic!("a worktree-removing delete of a standalone agent must be refused");
            };
            assert!(
                format!("{err:#}").contains("standalone agent"),
                "the refusal must name what it is refusing, got {err:#}"
            );
            assert!(
                folder.exists(),
                "dux never removes a standalone agent's folder"
            );
        }
    }

    #[test]
    fn deleting_a_drifted_attached_agent_keeps_both_branches() {
        // Drift inside an attached agent creates a SECOND branch. Both are kept:
        // the gate is per agent, not per branch.
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["develop"]);
        let worktree = attach_worktree(&repo, "develop");
        let out = crate::test_git::fixture_git()
            .args(["switch", "-c", "feature-x"])
            .current_dir(&worktree)
            .output()
            .unwrap();
        assert!(out.status.success());

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        // The branch-sync poller has already followed the drift.
        let mut session = sample_session("s1", "p1", "feature-x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "develop".to_string();
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        )
        .unwrap()
        .expect("ran");

        let branches = branch_list(&repo);
        assert!(
            branches.contains("develop") && branches.contains("feature-x"),
            "both branches must survive: {branches}"
        );
        // And the message names both, with a reason each: "existed before this
        // agent" is false of the branch the drift created.
        let message = crate::wire::delete_session_status_message(
            &crate::wire::DeleteReportFacts::from_finish_outcome(&outcome.finish),
            &outcome.removal,
        );
        assert!(
            message.contains(
                "Its branch \"feature-x\" was kept: this agent was on it, but nobody was asked"
            ) && message.contains("\"develop\" existed before this agent and was kept"),
            "each kept branch needs its own reason: {message}"
        );
    }

    #[test]
    fn deleting_a_project_keeps_the_branch_of_an_attached_agent() {
        // The cascade sends each agent through the same deferred removal a
        // single delete takes, with nobody asked about the branch, so it
        // inherits the gate: removing a project must not take the user's
        // `develop` with it.
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["develop", "dux-made"]);
        let attached = attach_worktree(&repo, "develop");
        let owned = attach_worktree(&repo, "dux-made");

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut a = sample_session("s1", "p1", "develop");
        a.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        a.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = attached.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&a).unwrap();
        engine.sessions.push(a);
        let mut b = sample_session("s2", "p1", "dux-made");
        b.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::CreatedByDux;
        b.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = owned.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&b).unwrap();
        engine.sessions.push(b);

        crate::engine::test_support::record_agents_worktrees(&engine);
        engine
            .apply(crate::engine::Command::DeleteProject {
                project_id: "p1".to_string(),
                project_name: "repo".to_string(),
            })
            .unwrap();
        // Both removals run on workers; wait for both to land.
        let mut landed = 0;
        while landed < 2 {
            let event = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("each removal reports");
            if matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. }) {
                landed += 1;
            }
            engine.process_worker_event(event);
        }

        let branches = branch_list(&repo);
        assert!(
            branches.contains("develop"),
            "the attached agent's pre-existing branch must survive the project delete: {branches}"
        );
        assert!(
            !branches.contains("dux-made"),
            "a branch dux created is still cleaned up by the cascade: {branches}"
        );
    }

    #[test]
    fn re_adopting_an_orphaned_worktree_launders_a_dux_made_branch_into_a_kept_one() {
        // Accepted, and pinned here: deleting without the checkbox keeps the
        // worktree and destroys the session row, so re-adopting the orphan
        // yields Adopted and a branch dux minted survives. Unknowable counts as
        // not-ours: losing a cleanup is recoverable, losing a branch is not.
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["dux-made"]);
        let worktree = attach_worktree(&repo, "dux-made");

        engine
            .projects
            .push(sample_project("p1", repo.to_str().unwrap()));
        let mut first = sample_session("s1", "p1", "dux-made");
        first
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::CreatedByDux;
        first
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&first).unwrap();
        engine.sessions.push(first);

        // Delete WITHOUT the checkbox: worktree and branch stay, row goes.
        crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Keep,
            None,
        )
        .unwrap()
        .expect("ran");
        assert!(worktree.exists());

        // Re-adopt the orphan.
        let mut second = sample_session("s2", "p1", "dux-made");
        second
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::Adopted;
        second
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_str().unwrap().to_string();
        engine.session_store.upsert_session(&second).unwrap();
        engine.sessions.push(second);

        crate::engine::test_support::record_agents_worktrees(&engine);
        let outcome = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s2",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        )
        .unwrap()
        .expect("ran");

        assert_eq!(
            outcome.removal,
            WorktreeRemoval::Performed {
                branches: current_only("dux-made", not_duxs("adopted")),
            }
        );
        let branches = branch_list(&repo);
        assert!(
            branches.contains("dux-made"),
            "the laundered branch survives, deliberately: {branches}"
        );
    }

    #[test]
    fn clearing_a_tab_retires_the_form_it_launched_with() {
        // The launched form lets a live tab keep its quoting after its provider
        // is renamed out of config, and it retires with the process: a survivor
        // would publish a provider name the workspace no longer runs.
        let (mut engine, _tmp) = test_engine();
        engine.launched_drop_paste.insert(
            TabId::new("s1"),
            crate::engine::LaunchedDropPaste {
                provider: "codex".to_string(),
                form: crate::config::WebDragDropPaste::SingleQuoted,
                command_name: "codex".to_string(),
            },
        );
        engine.clear_tab_runtime(TabIdRef::new("s1"));
        assert!(
            !engine.launched_drop_paste.contains_key(TabIdRef::new("s1")),
            "the launched paste profile must be torn down with the tab, like \
             every other tab-keyed runtime map"
        );
    }

    #[test]
    fn detach_conflicting_tears_down_all_tabs_but_keeps_support_rows() {
        use crate::pty::PtyClient;
        use std::time::Instant;
        let (mut engine, _tmp) = test_engine();
        let tmp = tempfile::tempdir().expect("worktree dir");
        let worktree = tmp.path().to_string_lossy().to_string();

        // The conflicting ("victim") session that holds the shared worktree's live
        // PTY, plus an extra tab with runtime state.
        let mut victim = sample_session("victim", "p1", "feat");
        victim
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.clone();
        engine.sessions.push(victim);
        engine.agent_tabs.insert(
            TabId::new("v-tab"),
            sample_tab("v-tab", "victim", "codex", 1),
        );
        engine.providers.insert(
            TabId::new("victim-slot"),
            PtyClient::spawn_with_env("cat", &[], tmp.path(), 24, 80, 1000, &[]).unwrap(),
        );
        engine
            .running_provider_pins
            .insert(TabId::new("v-tab"), ProviderKind::new("codex"));
        engine
            .pty_activity
            .insert("v-tab".to_string(), Instant::now());

        // A second session sharing the same worktree requests it.
        let mut requester = sample_session("req", "p1", "feat2");
        requester
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.clone();
        engine.sessions.push(requester);

        let requester = engine.session_by_id("req").cloned().expect("requester");
        let detached = engine.detach_conflicting_worktree_session(&requester);
        assert_eq!(detached.map(|d| d.id), Some("victim".to_string()));
        // Every tab of the victim is torn down (Main provider + the extra tab's
        // runtime maps)...
        assert!(!engine.providers.contains_key(TabIdRef::new("victim-slot")));
        assert!(!engine.pty_activity.contains_key("v-tab"));
        assert!(
            !engine
                .running_provider_pins
                .contains_key(TabIdRef::new("v-tab"))
        );
        // ...but its extra-tab ROW survives: the session still exists, detached.
        assert!(engine.agent_tabs.contains_key(TabIdRef::new("v-tab")));
    }

    /// Two spellings of one worktree are one worktree: a raw string compare
    /// would let a symlinked path start a second agent on another agent's
    /// working copy without stopping the first.
    #[test]
    fn detach_conflicting_sees_through_a_symlinked_spelling_of_the_worktree() {
        use crate::pty::PtyClient;
        let (mut engine, _tmp) = test_engine();
        let tmp = tempfile::tempdir().expect("worktree dir");
        let real = tmp.path().join("real");
        std::fs::create_dir_all(&real).expect("real worktree");
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).expect("symlink the worktree");

        let mut victim = sample_session("victim", "p1", "feat");
        victim
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = real.to_string_lossy().to_string();
        engine.sessions.push(victim);
        engine.providers.insert(
            TabId::new("victim-slot"),
            PtyClient::spawn_with_env("cat", &[], &real, 24, 80, 1000, &[]).unwrap(),
        );

        let mut requester = sample_session("req", "p1", "feat2");
        requester
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = link.to_string_lossy().to_string();
        let detached = engine.detach_conflicting_worktree_session(&requester);
        assert_eq!(detached.map(|d| d.id), Some("victim".to_string()));
        assert!(!engine.providers.contains_key(TabIdRef::new("victim-slot")));
    }

    #[test]
    fn detach_conflicting_detects_a_conflict_when_only_an_extra_tab_is_live() {
        use crate::pty::PtyClient;
        let (mut engine, _tmp) = test_engine();
        let tmp = tempfile::tempdir().expect("worktree dir");
        let worktree = tmp.path().to_string_lossy().to_string();

        // Victim whose SESSION-SLOT tab is dead (absent from `providers`) but a Support
        // tab is still live in the shared worktree.
        let mut victim = sample_session("victim", "p1", "feat");
        victim
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.clone();
        engine.sessions.push(victim);
        engine.agent_tabs.insert(
            TabId::new("v-tab"),
            sample_tab("v-tab", "victim", "codex", 1),
        );
        // Provider keyed under the EXTRA tab id, not the session/Main id.
        engine.providers.insert(
            TabId::new("v-tab"),
            PtyClient::spawn_with_env("cat", &[], tmp.path(), 24, 80, 1000, &[]).unwrap(),
        );

        let mut requester = sample_session("req", "p1", "feat2");
        requester
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.clone();
        engine.sessions.push(requester);

        // A Main-only check would MISS this (no "victim" key in `providers`); the
        // tab-aware detection finds it and tears the live extra tab down.
        let requester = engine.session_by_id("req").cloned().expect("requester");
        let detached = engine.detach_conflicting_worktree_session(&requester);
        assert_eq!(detached.map(|d| d.id), Some("victim".to_string()));
        assert!(!engine.providers.contains_key(TabIdRef::new("v-tab")));
    }

    #[test]
    fn finish_delete_session_removes_companion_terminals() {
        let (mut engine, _tmp) = test_engine();

        // A real worktree directory the companion PTY can `cwd` into.
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // `cat` is always on PATH and simply echoes: a safe stand-in terminal.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        assert!(
            engine
                .companion_terminals
                .values()
                .any(|t| t.owner == crate::model::TerminalOwner::Session("s1".to_string()))
        );

        engine
            .finish_delete_session("s1")
            .unwrap()
            .expect("outcome");

        assert!(
            !engine
                .companion_terminals
                .values()
                .any(|t| t.owner == crate::model::TerminalOwner::Session("s1".to_string())),
            "deleted session's companion terminals should be removed"
        );
    }

    #[test]
    fn finish_delete_session_leaves_project_terminals() {
        let (mut engine, _tmp) = test_engine();

        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat/x");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_tid, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");

        engine
            .finish_delete_session("s1")
            .unwrap()
            .expect("outcome");

        assert!(
            engine.companion_terminals.contains_key(&project_tid),
            "deleting an agent must not delete the project's own terminals"
        );
        assert!(
            !engine
                .companion_terminals
                .values()
                .any(|t| t.owner == crate::model::TerminalOwner::Session("s1".to_string())),
            "the session's own terminals are removed"
        );
    }

    #[test]
    fn finish_delete_session_detects_sibling_on_same_worktree() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut sibling = sample_session("s1", "p1", "feat/x");
        let mut deleted = sample_session("s2", "p1", "feat/y");
        // Force both to share a worktree path.
        sibling
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/wt/shared".to_string();
        deleted
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/wt/shared".to_string();
        engine.session_store.upsert_session(&sibling).unwrap();
        engine.session_store.upsert_session(&deleted).unwrap();
        engine.sessions.push(sibling);
        engine.sessions.push(deleted);

        let outcome = engine
            .finish_delete_session("s2")
            .unwrap()
            .expect("outcome");
        assert!(outcome.other_sessions_on_worktree);
        assert!(outcome.project_still_has_sessions);
    }

    fn unwrap_status(reaction: EventReaction) -> StatusUpdate {
        match reaction {
            EventReaction::Status(s) => s,
            other => panic!("expected Status reaction, got {:?}", reaction_kind(&other)),
        }
    }

    fn reaction_kind(r: &EventReaction) -> &'static str {
        match r {
            EventReaction::Nothing => "Nothing",
            EventReaction::Status(_) => "Status",
            EventReaction::ClearStatus(_) => "ClearStatus",
            EventReaction::StopProgramsSettled(_) => "StopProgramsSettled",
            EventReaction::TailscaleModeApplied { .. } => "TailscaleModeApplied",
            EventReaction::GhAvailabilityChanged { .. } => "GhAvailabilityChanged",
            EventReaction::GithubFactsChanged => "GithubFactsChanged",
            EventReaction::SettingsChanged => "SettingsChanged",
            EventReaction::Multi(_) => "Multi",
            EventReaction::RebuildLeftItems => "RebuildLeftItems",
            EventReaction::ReloadChangedFiles => "ReloadChangedFiles",
            EventReaction::ClampFilesCursor => "ClampFilesCursor",
            EventReaction::AgentLaunchReadyView(_) => "AgentLaunchReadyView",
            EventReaction::AgentLaunchFailedView(_) => "AgentLaunchFailedView",
            EventReaction::BrowserEntriesArrived { .. } => "BrowserEntriesArrived",
            EventReaction::ProjectWorktreesArrived { .. } => "ProjectWorktreesArrived",
            EventReaction::ManageableWorktreesArrived { .. } => "ManageableWorktreesArrived",
            EventReaction::OpenNewAgentPromptForPr { .. } => "OpenNewAgentPromptForPr",
            EventReaction::WorktreeRemoveSucceeded { .. } => "WorktreeRemoveSucceeded",
            EventReaction::WorktreeRemoveFailed { .. } => "WorktreeRemoveFailed",
            EventReaction::WorktreeRemoveKept { .. } => "WorktreeRemoveKept",
            EventReaction::WorktreeRemoveWaiting { .. } => "WorktreeRemoveWaiting",
            EventReaction::ResourceStatsArrived(_, _) => "ResourceStatsArrived",
            EventReaction::AddProjectAfterBranchCheckout { .. } => "AddProjectAfterBranchCheckout",
            EventReaction::AddProjectAfterInitialCommit { .. } => "AddProjectAfterInitialCommit",
            EventReaction::AddProjectAfterClone(_) => "AddProjectAfterClone",
            EventReaction::ContinueCreateAgentAfterInspection { .. } => {
                "ContinueCreateAgentAfterInspection"
            }
            EventReaction::DispatchProjectDefaultBranchCheckout { .. } => {
                "DispatchProjectDefaultBranchCheckout"
            }
            EventReaction::ApplyReloadedConfig(_) => "ApplyReloadedConfig",
            EventReaction::OpenConfigReloadFailedModal(_) => "OpenConfigReloadFailedModal",
            EventReaction::ConfigAdopted { .. } => "ConfigAdopted",
            EventReaction::ProjectPersistenceOutcome(_) => "ProjectPersistenceOutcome",
            EventReaction::StartupLogsArrived { .. } => "StartupLogsArrived",
            EventReaction::StartupLogContentArrived { .. } => "StartupLogContentArrived",
            EventReaction::FinishDeleteSessionView(_) => "FinishDeleteSessionView",
            EventReaction::BeginDeleteSessionView(_) => "BeginDeleteSessionView",
            EventReaction::DispatchAgentLaunchView(_) => "DispatchAgentLaunchView",
            EventReaction::DeleteTerminalView(_) => "DeleteTerminalView",
            EventReaction::ServerFlipPreflightReady { .. } => "ServerFlipPreflightReady",
            EventReaction::BackgroundServerPreflightReady { .. } => {
                "BackgroundServerPreflightReady"
            }
        }
    }

    // ── PullCompleted (Project) ──────────────────────────────────────────

    /// The key a running project pull holds its folder with.
    fn project_pull_key(repo_path: &str) -> InFlightKey {
        InFlightKey::ProjectFolder {
            path: repo_path.to_string(),
            action: crate::engine::ProjectFolderAction::Pull,
        }
    }

    #[test]
    fn pull_completed_project_ok_updates_branch_and_clears_inflight() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project);
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: Some("main".to_string()),
            },
            result: Ok(crate::worker::PullOutcome::Pulled {
                current_branch: Some("feature-x".to_string()),
                default_warning: None,
            }),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::info(
                    "Refreshed project \"p1-name\". Local branch is up to date with remote.",
                ),
            ),
        });

        assert_eq!(engine.project_folder_action(&repo_path), None);

        // Project's current branch is updated; status is NotLeading because
        // leading_branch is Some("main") and current_branch is "feature-x".
        let p = &engine.projects[0];
        assert_eq!(p.current_branch, "feature-x");
        assert_eq!(p.branch_status, ProjectBranchStatus::NotLeading);

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        assert_eq!(
            status.message,
            "Refreshed project \"p1-name\". Local branch is up to date with remote."
        );
    }

    /// With no leading branch on record, the branch status comes from what
    /// the pull worker read about the default branch, not from git asked again
    /// on the engine thread: a worker that found the checkout on its default
    /// leaves it leading, whatever the branch is called.
    #[test]
    fn pull_completed_project_takes_the_default_warning_from_the_worker() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/tmp/p1");
        project.leading_branch = None;
        engine.projects.push(project);
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path,
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: None,
            },
            result: Ok(crate::worker::PullOutcome::Pulled {
                current_branch: Some("trunk".to_string()),
                default_warning: None,
            }),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::info("Refreshed."),
            ),
        });

        assert_eq!(
            engine.projects[0].branch_status,
            ProjectBranchStatus::Leading
        );
    }

    /// A no-origin refresh still updates the project's current branch and
    /// resolves the keyed info final (nothing to pull is not a failure).
    #[test]
    fn pull_completed_project_no_origin_updates_branch_and_resolves_info() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project);
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: Some("main".to_string()),
            },
            result: Ok(crate::worker::PullOutcome::NoOrigin {
                current_branch: Some("feature-x".to_string()),
                default_warning: None,
            }),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::info(
                    "Project \"p1-name\" has no origin remote; nothing to pull. Local branch state refreshed.",
                ),
            ),
        });

        assert_eq!(engine.project_folder_action(&repo_path), None);
        let p = &engine.projects[0];
        assert_eq!(p.current_branch, "feature-x");

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        assert_eq!(status.key.as_deref(), Some("pull-project:p1"));
    }

    #[test]
    fn pull_completed_project_err_still_clears_inflight() {
        let (mut engine, _tmp) = test_engine();
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: None,
            },
            result: Err("network down".to_string()),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::error("Project refresh failed for \"p1-name\": network down"),
            ),
        });

        assert_eq!(engine.project_folder_action(&repo_path), None);
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Error);
        assert_eq!(
            status.message,
            "Project refresh failed for \"p1-name\": network down"
        );
    }

    // ── BranchSyncReady ──────────────────────────────────────────────────

    #[test]
    fn branch_sync_ready_changed_branch_returns_rebuild() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.sessions.push(sample_session("s1", "p1", "old"));
        let before_updated_at = engine.sessions[0].updated_at;

        let reaction = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "new".to_string(),
        )]));

        assert!(matches!(reaction, EventReaction::RebuildLeftItems));
        let s = &engine.sessions[0];
        assert_eq!(s.branch_name().expect("managed test session"), "new");
        assert!(s.updated_at >= before_updated_at);

        let loaded = engine.session_store.load_sessions().expect("load");
        let stored = loaded.iter().find(|s| s.id == "s1").expect("stored s1");
        assert_eq!(stored.branch_name(), Some("new"));

        // The pull-request plan asks about the branch the agent is on now.
        let planned: Vec<String> = engine
            .pr_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .filter_map(|entry| entry.discovery.as_ref().map(|d| d.current.name.clone()))
            .collect();
        assert_eq!(planned, vec!["new".to_string()]);
        assert!(
            engine.pr_last_checked.contains_key("s1"),
            "the branch it moved to is asked about at once"
        );
    }

    /// A move that lands while a check for the old branch is still running,
    /// and inside the debounce that check started, is not lost: the new
    /// branch's check runs once the old one has finished and the window has
    /// passed, with the blind poll switched off.
    #[test]
    fn a_branch_check_refused_by_a_running_check_runs_once_it_can() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.sessions.push(sample_session("s1", "p1", "feat/a"));
        // A check for feat/a is running, dispatched 9.5 seconds ago.
        engine.mark_in_flight(InFlightKey::PrCheck("s1".to_string()));
        let dispatched = Instant::now()
            .checked_sub(std::time::Duration::from_millis(9_500))
            .expect("the monotonic clock reads later than the rewind");
        engine.pr_last_checked.insert("s1".to_string(), dispatched);
        let asked_for_a = pr_status_ready(vec![("s1".to_string(), None)]);

        engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "feat/b".to_string(),
        )]));
        assert_eq!(
            engine.pr_last_checked.get("s1"),
            Some(&dispatched),
            "refused while the feat/a check runs"
        );
        engine.process_worker_event(asked_for_a);

        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while engine.pr_last_checked.get("s1") == Some(&dispatched) {
            assert!(
                Instant::now() < deadline,
                "feat/b was never checked after the feat/a check finished"
            );
            if let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(50))
            {
                engine.process_worker_event(event);
            }
        }
    }

    #[test]
    fn branch_sync_ready_no_change_returns_nothing() {
        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "same"));

        let reaction = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "same".to_string(),
        )]));

        assert!(matches!(reaction, EventReaction::Nothing));
        let loaded = engine.session_store.load_sessions().expect("load");
        assert!(loaded.iter().all(|s| s.id != "s1"));
    }

    #[test]
    fn branch_sync_updates_current_branch_but_not_title_or_initial_branch() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "server-mode");
        session.title = Some("server-mode".into());
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "server-mode".into();
        engine.sessions.push(session);

        engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "agent-tabs".to_string(),
        )]));

        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        // The current branch follows git...
        assert_eq!(s.branch_name().expect("managed test session"), "agent-tabs");
        // ...but the human name and the original branch are durable/immutable.
        assert_eq!(s.title.as_deref(), Some("server-mode"));
        assert_eq!(
            s.initial_branch().expect("managed test session"),
            "server-mode"
        );
    }

    #[test]
    fn rename_log_line_includes_session_id_new_previous_and_original() {
        let msg = branch_rename_log_line("sess-1", "My Agent", "XYZ", "ABC", "DEF");
        // Past tense (fires after the git rename succeeded) and carries the
        // session identifier + label the code it replaced logged.
        assert_eq!(
            msg,
            "[sess-1] agent \"My Agent\" renamed branch to XYZ from ABC (original branch name was DEF)"
        );
        assert!(msg.contains("sess-1"));
        assert!(msg.contains("renamed"));
        assert!(!msg.contains("renaming"));
    }

    #[test]
    fn drift_log_line_includes_session_id_new_previous_and_original() {
        let msg = branch_drift_log_line(
            "sess-1",
            "My Agent",
            "agent-tabs",
            "server-mode",
            "server-mode",
        );
        assert_eq!(
            msg,
            "[sess-1] agent \"My Agent\" branch changed externally to agent-tabs from server-mode \
             (original was server-mode). If unexpected, check for git activity in the worktree outside dux"
        );
        assert!(msg.contains("sess-1"));
        assert!(msg.contains("check for git activity in the worktree outside dux"));
    }

    #[test]
    fn branch_sync_skips_session_with_rename_in_flight() {
        // A session whose own rename is mid-flight must not be treated as
        // external drift by the branch-sync poller: no mutation, no warn.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "server-mode");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "server-mode".into();
        engine.sessions.push(session);
        // Simulate the dispatch marker set by `apply_rename_session`.
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));

        // The poller observes the (about-to-be) renamed branch first.
        let reaction = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "agent-tabs".to_string(),
        )]));

        // Nothing changed: the guard skipped the session entirely.
        assert!(matches!(reaction, EventReaction::Nothing));
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.branch_name().expect("managed test session"),
            "server-mode",
            "the mid-rename session's branch must not be mutated by branch-sync"
        );
        let loaded = engine.session_store.load_sessions().expect("load");
        assert!(loaded.iter().all(|s| s.id != "s1"));
    }

    /// A drift dux could not save leaves the agent in memory as the database
    /// holds it, so the next branch check meets the drift again and saves it
    /// once the database takes writes. It is reported on a surface once, not
    /// on every check.
    #[test]
    fn branch_sync_drift_that_cannot_be_saved_is_reported_once() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "server-mode");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .unwrap()
            .execute_batch(
                "create trigger refuse_session_update before update on agent_sessions \
                 begin select raise(abort, 'disk is full'); end",
            )
            .unwrap();

        let drift =
            || WorkerEvent::branch_sync_moved(vec![("s1".to_string(), "agent-tabs".to_string())]);

        let first = engine.process_worker_event(drift());
        let EventReaction::Status(status) = first else {
            panic!("expected one warning, got {first:?}");
        };
        assert_eq!(status.tone, StatusTone::Warning);
        assert!(
            status
                .message
                .contains("changed to \"agent-tabs\" outside dux, but dux could not save it")
                && status.message.contains("disk is full"),
            "{}",
            status.message
        );
        assert_eq!(engine.sessions[0].branch_name(), Some("server-mode"));

        let again = engine.process_worker_event(drift());
        assert!(
            matches!(again, EventReaction::Nothing),
            "the same unsaved drift is not reported on every check: {again:?}"
        );
        assert_eq!(engine.sessions[0].branch_name(), Some("server-mode"));
    }

    #[test]
    fn branch_sync_scoped_skip_ignores_expected_rename_branches() {
        // The scoped in-flight guard skips silently only for the rename's own
        // expected branches (still-pending old OR target new). Both must be
        // skipped without mutating the session.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "old-branch".into();
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        // Observing the expected NEW branch mid-rename is skipped.
        let r = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "new-branch".to_string(),
        )]));
        assert!(matches!(r, EventReaction::Nothing));
        // Observing the still-pending OLD branch is also skipped.
        let r = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "old-branch".to_string(),
        )]));
        assert!(matches!(r, EventReaction::Nothing));

        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.branch_name().expect("managed test session"),
            "old-branch",
            "expected rename branches must never mutate the session mid-rename"
        );
    }

    /// A deferred worktree removal that finds another agent living in the
    /// directory keeps it, and says who is there.
    ///
    /// The removal runs once the dying agent's PTYs reap, and a standalone
    /// agent created in that window occupies the directory unseen by the
    /// closing-session guard, which only blocks new tabs on the dying agent.
    #[test]
    fn a_deferred_removal_keeps_a_directory_another_agent_moved_into() {
        let (mut engine, tmp) = test_engine();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let worktree = tmp.path().join("wt");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join("live.txt"), "in use\n").unwrap();
        // The agent that moved in while the other was shutting down, reaching
        // the directory by a different spelling for good measure.
        let link = tmp.path().join("link-to-wt");
        std::os::unix::fs::symlink(&worktree, &link).unwrap();
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                &link.to_string_lossy(),
            ));

        let message =
            engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
                branches: crate::branch_history::BranchPlan::default(),
                session_id: "s1".to_string(),
                project_path: repo.to_string_lossy().to_string(),
                managed: crate::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "feat".to_string(),
                    initial_branch: "feat".to_string(),
                    branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.to_string_lossy().to_string(),
                },
                busy_message: "Removing worktree\u{2026}".to_string().into(),
                processes: crate::engine::RemovalProcesses::none(),
            });

        assert!(
            message.contains("Kept the worktree"),
            "the outcome must say the directory stayed, got {message:?}"
        );
        assert!(
            message.contains("sa1-title"),
            "and name who is in it, got {message:?}"
        );
        assert!(worktree.exists(), "the directory must still be there");
        assert!(
            !engine.pending_deletions.contains("s1"),
            "no removal worker was dispatched, so nothing may be left marked pending"
        );
    }

    #[test]
    fn branch_sync_unexpected_branch_mid_rename_is_deferred_not_applied() {
        // The scoped guard's UNEXPECTED path: a branch that is neither the
        // pending old name nor the target new name appears while a rename is in
        // flight. The guard logs the anomaly but still defers (no mutation
        // mid-rename, which would race `BranchRenameCompleted`).
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "old-branch".into();
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        let r = engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "surprise-branch".to_string(),
        )]));

        assert!(matches!(r, EventReaction::Nothing));
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.branch_name().expect("managed test session"),
            "old-branch",
            "an unexpected mid-rename branch must not mutate the session"
        );
        let loaded = engine.session_store.load_sessions().expect("load");
        assert!(loaded.iter().all(|s| s.id != "s1"));
    }

    #[test]
    fn revert_optimistic_rename_unwinds_title_marker_and_expectation() {
        // On a synchronous worker-spawn failure no `BranchRenameCompleted`
        // fires, so the call site unwinds the optimistic state itself:
        // restoring the title, clearing the in-flight marker and the expected
        // branch, or the Busy hangs and drift detection freezes.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("optimistic-new-name".into());
        engine.sessions.push(session);
        // The optimistic state `apply_rename_session` sets up before dispatch.
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        engine.revert_optimistic_rename("s1", Some("original-title".into()));

        assert!(
            !engine.is_in_flight(&InFlightKey::BranchRename("s1".into())),
            "the in-flight marker must be cleared so future renames aren't blocked"
        );
        assert!(
            !engine.rename_expected.contains_key("s1"),
            "the expected-branch stash must be dropped so branch-sync resumes"
        );
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.title.as_deref(),
            Some("original-title"),
            "the optimistic title must be reverted"
        );
        let loaded = engine.session_store.load_sessions().expect("load");
        let stored = loaded.iter().find(|s| s.id == "s1").expect("stored s1");
        assert_eq!(stored.title.as_deref(), Some("original-title"));
    }

    #[test]
    fn branch_rename_completed_success_updates_branch_and_clears_guards() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        let session = sample_session("s1", "p1", "old-branch");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        let reaction = engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
            session_id: "s1".into(),
            new_branch: "new-branch".into(),
            previous_title: None,
            result: Ok(()),
            status: crate::engine::ResolvedFinal::new(
                "rename:s1",
                crate::engine::Final::info("renamed"),
            ),
        });

        assert!(matches!(reaction, EventReaction::Multi(_)));
        assert!(!engine.is_in_flight(&InFlightKey::BranchRename("s1".into())));
        assert!(!engine.rename_expected.contains_key("s1"));
        assert_eq!(engine.sessions[0].branch_name(), Some("new-branch"));
        let stored = engine.session_store.load_sessions().unwrap();
        assert_eq!(stored[0].branch_name(), Some("new-branch"));
        // The pull-request plan asks about the renamed branch from now on.
        let planned: Vec<String> = engine
            .pr_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .filter_map(|entry| entry.discovery.as_ref().map(|d| d.current.name.clone()))
            .collect();
        assert_eq!(planned, vec!["new-branch".to_string()]);
        assert!(
            engine.pr_last_checked.contains_key("s1"),
            "the renamed branch is asked about at once"
        );
        // Renaming the branch dux minted keeps it the branch dux minted, then,
        // so a pull request older than the agent is still refused for it, and
        // that survives a restart.
        let created_at = engine.sessions[0].created_at;
        let minted = engine.pr_sync_sessions.lock().unwrap()[0]
            .discovery
            .as_ref()
            .unwrap()
            .current
            .identity_at;
        assert_eq!(minted, Some(created_at));
        assert_eq!(
            engine.session_store.load_minted_branch_renames().unwrap(),
            vec![("s1".to_string(), "new-branch".to_string())]
        );
        // A later switch to some other branch is drift, and drops it.
        engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "develop".to_string(),
        )]));
        let minted = engine.pr_sync_sessions.lock().unwrap()[0]
            .discovery
            .as_ref()
            .unwrap()
            .current
            .identity_at;
        assert_eq!(minted, None);
        // And renaming that other branch to the name the minted one once had
        // does not make it the minted one: the drift ended the marker.
        engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
            session_id: "s1".into(),
            new_branch: "new-branch".into(),
            previous_title: None,
            result: Ok(()),
            status: crate::engine::ResolvedFinal::new(
                "rename:s1",
                crate::engine::Final::info("renamed"),
            ),
        });
        let minted = engine.pr_sync_sessions.lock().unwrap()[0]
            .discovery
            .as_ref()
            .unwrap()
            .current
            .identity_at;
        assert_eq!(minted, None);
        assert_eq!(
            engine.session_store.load_minted_branch_renames().unwrap(),
            Vec::<(String, String)>::new()
        );
    }

    /// A rename that moved the branch to the agent's new name leaves no custom
    /// title behind, so the label keeps following the branch afterwards; a
    /// custom title that differs from the branch is kept.
    #[test]
    fn branch_rename_completed_drops_a_title_that_only_repeats_the_branch() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("new-branch".into());
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let mut other = sample_session("s2", "p1", "other-old");
        other.title = Some("Something else".into());
        engine.session_store.upsert_session(&other).unwrap();
        engine.sessions.push(other);

        for (id, branch) in [("s1", "new-branch"), ("s2", "other-new")] {
            engine.mark_in_flight(InFlightKey::BranchRename(id.into()));
            engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
                session_id: id.into(),
                new_branch: branch.into(),
                previous_title: None,
                result: Ok(()),
                status: crate::engine::ResolvedFinal::new(
                    "rename",
                    crate::engine::Final::info("renamed"),
                ),
            });
        }

        let stored = engine.session_store.load_sessions().unwrap();
        let title = |id: &str| {
            stored
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.title.clone())
        };
        assert_eq!(title("s1"), None, "the label follows the branch again");
        assert_eq!(engine.sessions[0].display_label(), "new-branch");
        assert_eq!(title("s2").as_deref(), Some("Something else"));
    }

    #[test]
    fn branch_rename_completed_error_clears_marker_and_expected_and_reverts_title() {
        // The Err arm (also the shape the panic_event synthesises) must revert
        // the title AND clear both the in-flight marker and the expected-branch
        // stash so drift detection is never permanently frozen.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "old-branch");
        session.title = Some("renamed-optimistically".into());
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::BranchRename("s1".into()));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
            session_id: "s1".into(),
            new_branch: "new-branch".into(),
            previous_title: Some("original-title".into()),
            result: Err("boom".into()),
            status: crate::engine::ResolvedFinal::error("k", "failed"),
        });

        assert!(!engine.is_in_flight(&InFlightKey::BranchRename("s1".into())));
        assert!(!engine.rename_expected.contains_key("s1"));
        let s = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(
            s.title.as_deref(),
            Some("original-title"),
            "the optimistic title must be reverted on failure"
        );
    }

    #[test]
    fn panicking_rename_worker_still_clears_in_flight_marker() {
        // A rename worker that panics must not permanently freeze drift
        // detection: the panic-safe primitive's `panic_event` synthesises the
        // completion event, whose handler clears the in-flight marker. This
        // exercises the real spawn→panic→panic_event→handler path.
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "p1", "old-branch"));
        engine.rename_expected.insert(
            "s1".into(),
            crate::engine::RenameExpectation {
                old_branch: "old-branch".into(),
                new_branch: "new-branch".into(),
            },
        );

        engine.spawn_background_worker(
            crate::engine::BackgroundWorkerSpec {
                label: "branch-rename-test".into(),
                in_flight_key: Some(InFlightKey::BranchRename("s1".into())),
                panic_event: Some(Box::new(|reason| WorkerEvent::BranchRenameCompleted {
                    session_id: "s1".into(),
                    new_branch: "new-branch".into(),
                    previous_title: None,
                    result: Err(reason.clone()),
                    status: crate::engine::ResolvedFinal::error("k", format!("panic: {reason}")),
                })),
            },
            |_tx| panic!("simulated rename worker panic"),
        );

        // The marker is set by spawn_background_worker until the completion
        // event arrives.
        assert!(engine.is_in_flight(&InFlightKey::BranchRename("s1".into())));

        // Drain the synthesised panic completion and process it.
        let ev = engine
            .worker_rx
            .recv()
            .expect("panic_event should post a completion");
        engine.process_worker_event(ev);

        assert!(
            !engine.is_in_flight(&InFlightKey::BranchRename("s1".into())),
            "a panicking rename worker must still clear the in-flight marker"
        );
        assert!(
            !engine.rename_expected.contains_key("s1"),
            "a panicking rename worker must still clear the expected-branch stash"
        );
    }

    // ── ChangedFilesReady (stale-poll race) ──────────────────────────────

    fn sample_changed_file(path: &str) -> crate::model::ChangedFile {
        crate::model::ChangedFile {
            status: "M".to_string(),
            path: path.to_string(),
            additions: 1,
            deletions: 0,
            binary: false,
            diff_excluded: false,
            renamed_from: None,
            kind: crate::model::ChangedFileKind::File,
            non_utf8_name: false,
        }
    }

    #[test]
    fn changed_files_ready_matching_worktree_applies_and_clamps() {
        let (mut engine, _tmp) = test_engine();
        let worktree = PathBuf::from("/tmp/wt-current");
        *engine.watched_worktree.lock().unwrap() = Some(worktree.clone());

        let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
            outcome: Ok((
                vec![sample_changed_file("staged.txt")],
                vec![sample_changed_file("unstaged.txt")],
            )),
            worktree,
            read: 0,
        });

        // The view follow-up that repaints the TUI's changed-files pane.
        assert!(matches!(reaction, EventReaction::ClampFilesCursor));
        assert_eq!(engine.staged_files.len(), 1);
        assert_eq!(engine.staged_files[0].path, "staged.txt");
        assert_eq!(engine.unstaged_files.len(), 1);
        assert_eq!(engine.unstaged_files[0].path, "unstaged.txt");
    }

    /// A listing whose read started before one already applied saw an older
    /// tree, and does not replace it however late it lands.
    #[test]
    fn an_older_changed_files_read_never_replaces_a_newer_one() {
        let (mut engine, _tmp) = test_engine();
        let worktree = PathBuf::from("/tmp/wt-current");
        *engine.watched_worktree.lock().unwrap() = Some(worktree.clone());
        let (older, newer) = {
            let mut queue = engine.changed_files_refresh.lock().unwrap();
            (queue.start_read(), queue.start_read())
        };
        let listing = |path: &str, read: u64| WorkerEvent::ChangedFilesReady {
            outcome: Ok((vec![sample_changed_file(path)], Vec::new())),
            worktree: worktree.clone(),
            read,
        };

        engine.process_worker_event(listing("after-the-stage.txt", newer));
        let late = engine.process_worker_event(listing("before-the-stage.txt", older));

        assert!(matches!(late, EventReaction::Nothing));
        assert_eq!(engine.staged_files[0].path, "after-the-stage.txt");
    }

    /// A read git could not answer must not be flattened into "no changes":
    /// blanking the pane would tell the user their worktree is clean when dux
    /// has no idea what is in it. A blip is also silent: the streak is what
    /// says something is actually wrong.
    #[test]
    fn changed_files_ready_failure_leaves_the_lists_alone() {
        let (mut engine, _tmp) = test_engine();
        let worktree = PathBuf::from("/tmp/wt-current");
        *engine.watched_worktree.lock().unwrap() = Some(worktree.clone());
        engine.staged_files = vec![sample_changed_file("keep-staged.txt")];
        engine.unstaged_files = vec![sample_changed_file("keep-unstaged.txt")];

        let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
            outcome: Err("git status failed: index.lock exists".to_string()),
            worktree,
            read: 0,
        });

        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.staged_files[0].path, "keep-staged.txt");
        assert_eq!(engine.unstaged_files[0].path, "keep-unstaged.txt");
    }

    /// The terminal UI's own poller and the browser both report a standing git
    /// failure from the one tracker, so they say the same sentence on the same
    /// key.
    #[test]
    fn a_standing_changed_files_failure_reaches_the_status_line() {
        let (mut engine, _tmp) = test_engine();
        let worktree = PathBuf::from("/tmp/wt-current");
        engine
            .sessions
            .push(crate::engine::test_support::sample_session(
                "s1", "p1", "b1",
            ));
        *engine.watched_worktree.lock().unwrap() = Some(worktree.clone());
        engine.watched_session_id = Some("s1".to_string());

        let mut warnings = Vec::new();
        for _ in 0..crate::changes_status::ERROR_WARN_THRESHOLD {
            let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
                outcome: Err("git status failed: index.lock exists".to_string()),
                worktree: worktree.clone(),
                read: 0,
            });
            if let EventReaction::Status(status) = reaction {
                warnings.push(status);
            }
        }

        assert_eq!(warnings.len(), 1, "a streak warns once, not once per cycle");
        let warning = &warnings[0];
        assert_eq!(warning.tone, crate::statusline::StatusTone::Warning);
        assert_eq!(
            warning.key.as_deref(),
            Some(crate::changes_status::warn_key("s1").as_str())
        );
        assert!(
            warning.message.contains("dux.log") && !warning.message.contains("index.lock"),
            "git's text stays in dux.log: {}",
            warning.message
        );

        // A read that works again takes the warning down on its key, with no
        // message in its place.
        let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
            outcome: Ok((Vec::new(), Vec::new())),
            worktree,
            read: 0,
        });
        let EventReaction::Multi(parts) = reaction else {
            panic!("a read that works again owes both a repaint and a withdrawal")
        };
        assert!(
            !parts
                .iter()
                .any(|part| matches!(part, EventReaction::Status(_))),
            "nothing is said in the warning's place: {parts:?}"
        );
        assert!(
            parts.iter().any(|part| matches!(
                part,
                EventReaction::ClearStatus(key) if *key == crate::changes_status::warn_key("s1")
            )),
            "{parts:?}"
        );
    }

    #[test]
    fn changed_files_ready_stale_worktree_is_dropped() {
        let (mut engine, _tmp) = test_engine();
        // Watch has since moved to a different worktree.
        *engine.watched_worktree.lock().unwrap() = Some(PathBuf::from("/tmp/wt-now"));
        // Seed existing lists so we can prove they are left untouched.
        engine.staged_files = vec![sample_changed_file("keep-staged.txt")];
        engine.unstaged_files = vec![sample_changed_file("keep-unstaged.txt")];

        let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
            outcome: Ok((
                vec![sample_changed_file("stale-staged.txt")],
                vec![sample_changed_file("stale-unstaged.txt")],
            )),
            // Computed for the worktree we have since stopped watching.
            worktree: PathBuf::from("/tmp/wt-stale"),
            read: 0,
        });

        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.staged_files.len(), 1);
        assert_eq!(engine.staged_files[0].path, "keep-staged.txt");
        assert_eq!(engine.unstaged_files.len(), 1);
        assert_eq!(engine.unstaged_files[0].path, "keep-unstaged.txt");
    }

    #[test]
    fn changed_files_ready_dropped_when_watch_cleared() {
        let (mut engine, _tmp) = test_engine();
        // No worktree watched (the watch was cleared, e.g. no session focused).
        assert!(engine.watched_worktree.lock().unwrap().is_none());
        engine.staged_files = vec![sample_changed_file("keep.txt")];

        let reaction = engine.process_worker_event(WorkerEvent::ChangedFilesReady {
            outcome: Ok((
                vec![sample_changed_file("stale.txt")],
                vec![sample_changed_file("stale.txt")],
            )),
            worktree: PathBuf::from("/tmp/wt-stale"),
            read: 0,
        });

        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.staged_files.len(), 1);
        assert_eq!(engine.staged_files[0].path, "keep.txt");
        assert!(engine.unstaged_files.is_empty());
    }

    // ── PrStatusReady ────────────────────────────────────────────────────

    /// The repository `owner_repo` on github.com, as the sync reports an
    /// agent's own.
    fn own_repository(owner_repo: &str) -> crate::git::GitHubRemote {
        crate::git::GitHubRemote {
            host: "github.com".to_string(),
            owner_repo: owner_repo.to_string(),
        }
    }

    /// A `PrStatusReady` in which discovery found each agent's pull request,
    /// or nothing for a `None`.
    fn pr_status_ready(results: Vec<(String, Option<PrInfo>)>) -> WorkerEvent {
        WorkerEvent::PrStatusReady(
            results
                .into_iter()
                .map(|(session_id, pr)| crate::worker::PrStatusResult {
                    session_id,
                    asked_at: std::time::Instant::now(),
                    answers: pr
                        .into_iter()
                        .map(crate::worker::PrSyncAnswer::Found)
                        .collect(),
                    asked: Vec::new(),
                    own_repo: None,
                })
                .collect(),
        )
    }

    #[test]
    fn pr_status_ready_batch_applies_live_results_and_drops_deleted_ones() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("live", "p1", "feat");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let pr = PrInfo {
            number: 17,
            state: PrState::Open,
            title: "Live PR".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://github.com/o/r/pull/17".into(),
            ..Default::default()
        };

        let reaction = engine.process_worker_event(pr_status_ready(vec![
            ("deleted".into(), Some(pr.clone())),
            ("live".into(), Some(pr)),
        ]));

        assert!(matches!(reaction, EventReaction::RebuildLeftItems));
        assert!(engine.shown_pr("deleted").is_none());
        assert!(!engine.pr_last_checked.contains_key("deleted"));
        assert_eq!(engine.shown_pr("live").map(|pr| pr.number), Some(17));
        assert!(engine.pr_last_checked.contains_key("live"));
    }

    #[test]
    fn gh_status_checked_not_installed_denies_all_hosts() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.set_github_host_policy(crate::gh::GithubHostPolicy::Hosts(
            ["git.example.com".to_string()].into_iter().collect(),
        ));

        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::NotInstalled,
        });

        // Losing `gh` is a transition, so it is published and explained rather
        // than swallowed.
        let EventReaction::Multi(reactions) = reaction else {
            panic!("expected the availability transition to be reported");
        };
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::GhAvailabilityChanged { available: false }))
        );
        assert_eq!(engine.gh_status, GhStatus::NotInstalled);
        assert_eq!(
            engine.github_host_policy(),
            crate::gh::GithubHostPolicy::DenyAll
        );
    }

    #[test]
    fn adopt_gh_probe_answers_each_probe_result() {
        let (mut engine, _tmp) = test_engine();

        engine.gh_status = GhStatus::Available;
        let (status, reason) = engine.adopt_gh_probe(crate::gh::GhProbe::NotInstalled);
        assert_eq!(status, GhStatus::NotInstalled);
        assert_eq!(reason, None);
        assert_eq!(
            engine.github_host_policy(),
            crate::gh::GithubHostPolicy::DenyAll
        );

        engine.gh_status = GhStatus::Unknown;
        let (status, reason) =
            engine.adopt_gh_probe(crate::gh::GhProbe::Transient("timed out".to_string()));
        assert_eq!(
            status,
            GhStatus::Unreachable,
            "with no earlier verdict, a transient failure names unreachable"
        );
        assert_eq!(reason.as_deref(), Some("timed out"));

        engine.gh_status = GhStatus::NotAuthenticated;
        let (status, _) = engine.adopt_gh_probe(crate::gh::GhProbe::Transient("busy".to_string()));
        assert_eq!(
            status,
            GhStatus::NotAuthenticated,
            "a transient failure never overwrites a verdict dux already holds"
        );

        let (status, reason) = engine.adopt_gh_probe(crate::gh::GhProbe::Decided {
            available: true,
            policy: crate::gh::GithubHostPolicy::LegacyNameRule,
            protocols: BTreeMap::default(),
        });
        assert_eq!(status, GhStatus::Available);
        assert_eq!(reason, None);
        assert_eq!(
            engine.github_host_policy(),
            crate::gh::GithubHostPolicy::LegacyNameRule
        );

        let (status, _) = engine.adopt_gh_probe(crate::gh::GhProbe::Decided {
            available: false,
            policy: crate::gh::GithubHostPolicy::LegacyNameRule,
            protocols: BTreeMap::default(),
        });
        assert_eq!(status, GhStatus::NotAuthenticated);
    }

    #[test]
    fn gh_probe_log_retry_clause_says_whether_dux_will_ask_again() {
        let (mut engine, _tmp) = test_engine();

        engine.github_integration_enabled = false;
        assert_eq!(
            engine.gh_probe_log_retry_clause(),
            "",
            "an integration that is off is not a failure to retry"
        );

        engine.github_integration_enabled = true;
        engine.config.ui.github_probe_interval_secs = 0;
        assert!(
            engine
                .gh_probe_log_retry_clause()
                .contains("periodic re-check is disabled"),
        );

        engine.config.ui.github_probe_interval_secs = 60;
        assert!(engine.gh_probe_log_retry_clause().contains("every 60s"));
    }

    /// The boot probe's happy answer must not push a line onto the TUI's
    /// single status line: it would land after, and cover, whatever startup
    /// already had to say.
    #[test]
    fn gh_status_checked_gaining_availability_at_boot_is_silent() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Unknown;

        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Decided {
                available: true,
                policy: crate::gh::GithubHostPolicy::LegacyNameRule,
                protocols: BTreeMap::default(),
            },
        });

        assert!(matches!(
            reaction,
            EventReaction::GhAvailabilityChanged { available: true }
        ));
        assert_eq!(engine.gh_status, GhStatus::Available);
    }

    /// A probe that moves only the hosts tells the browser to refetch the
    /// clone dialog's hosts; one that moves nothing tells it nothing.
    #[test]
    fn gh_status_checked_moving_only_the_hosts_says_so() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        let decided = |hosts: &[&str]| crate::gh::GhProbe::Decided {
            available: true,
            policy: crate::gh::GithubHostPolicy::Hosts(
                hosts.iter().map(|host| (*host).to_string()).collect(),
            ),
            protocols: BTreeMap::default(),
        };
        engine.set_github_host_policy(crate::gh::GithubHostPolicy::Hosts(
            ["github.com".to_string()].into(),
        ));

        let moved = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: decided(&["github.com", "ghe.corp.example"]),
        });
        assert!(
            matches!(moved, EventReaction::GithubFactsChanged),
            "{moved:?}"
        );

        let same = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: decided(&["github.com", "ghe.corp.example"]),
        });
        assert!(matches!(same, EventReaction::Nothing), "{same:?}");
    }

    #[test]
    fn gh_status_checked_recovering_after_an_outage_is_silent() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::NotAuthenticated;

        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Decided {
                available: true,
                policy: crate::gh::GithubHostPolicy::LegacyNameRule,
                protocols: BTreeMap::default(),
            },
        });

        assert!(matches!(
            reaction,
            EventReaction::GhAvailabilityChanged { available: true }
        ));
    }

    #[test]
    fn gh_status_checked_losing_availability_says_so() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;

        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Decided {
                available: false,
                policy: crate::gh::GithubHostPolicy::DenyAll,
                protocols: BTreeMap::default(),
            },
        });

        let EventReaction::Multi(reactions) = reaction else {
            panic!("expected losing gh to be both published and explained");
        };
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::GhAvailabilityChanged { available: false }))
        );
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::Status(_)))
        );
    }

    /// An on-demand re-check is a question, so it is answered even when the
    /// answer is the good one.
    #[test]
    fn gh_status_checked_on_demand_reports_success_too() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Unknown;
        engine.gh_probe.announce_outcome = true;

        let reaction = engine.process_worker_event(WorkerEvent::GhStatusChecked {
            generation: engine.gh_probe.generation,
            outcome: crate::gh::GhProbe::Decided {
                available: true,
                policy: crate::gh::GithubHostPolicy::LegacyNameRule,
                protocols: BTreeMap::default(),
            },
        });

        let EventReaction::Multi(reactions) = reaction else {
            panic!("expected an asked-for check to answer the question");
        };
        assert!(
            reactions
                .iter()
                .any(|r| matches!(r, EventReaction::Status(_)))
        );
    }

    #[test]
    fn a_failed_startup_log_read_names_the_agent_and_the_project_as_chips() {
        let (mut engine, _tmp) = test_engine();
        let scope_label = crate::prose::Prose::new()
            .text("agent ")
            .quoted("feat/login")
            .text(" in project ")
            .quoted("shop");

        let reaction = engine.process_worker_event(WorkerEvent::StartupCommandLogsLoaded {
            scope_label,
            result: Err("disk gone".to_string()),
        });

        let EventReaction::Status(update) = reaction else {
            panic!("a failed read is a status");
        };
        assert_eq!(
            update.message,
            "Could not read startup command logs for agent \"feat/login\" in project \"shop\": disk gone"
        );
        let names: Vec<_> = update
            .segments
            .expect("built from parts")
            .into_iter()
            .filter_map(|segment| match segment {
                ProseSegment::Name { name, .. } => Some(name),
                ProseSegment::Text(_) => None,
            })
            .collect();
        assert_eq!(names, ["feat/login", "shop"]);
    }

    #[test]
    fn project_setup_inspection_events_preserve_branch_state_and_followups() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project.clone());

        let reaction = engine.process_worker_event(WorkerEvent::CreateAgentBranchInspected {
            project: project.clone(),
            result: Ok(CreateAgentBranchInspection {
                current_branch: "feature".into(),
                leading_branch: "main".into(),
                copy_start_warning: None,
            }),
            status_op_id: None,
        });
        assert!(matches!(
            reaction,
            EventReaction::ContinueCreateAgentAfterInspection { .. }
        ));
        assert_eq!(engine.projects[0].current_branch, "feature");
        assert_eq!(
            engine.projects[0].branch_status,
            ProjectBranchStatus::NotLeading
        );

        let reaction = engine.process_worker_event(WorkerEvent::ProjectBranchStatusReady {
            project_id: "p1".into(),
            result: Ok(("main".into(), ProjectBranchStatus::Leading)),
        });
        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.projects[0].current_branch, "main");

        let reaction =
            engine.process_worker_event(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project,
                result: Ok((
                    "feature".into(),
                    Some(BranchWarningKind::Known {
                        default_branch: "main".into(),
                    }),
                )),
                status_op_id: None,
            });
        assert!(matches!(
            reaction,
            EventReaction::DispatchProjectDefaultBranchCheckout { .. }
        ));
    }

    #[test]
    fn project_setup_completion_events_release_gates_and_update_projects() {
        let (mut engine, _tmp) = test_engine();
        let path = "/tmp/new-project".to_string();
        engine.mark_in_flight(InFlightKey::InitialCommit(path.clone()));
        let reaction = engine.process_worker_event(WorkerEvent::InitialCommitCreated {
            add: crate::worker::InitialCommitAdd {
                path: path.clone(),
                name: "new".into(),
                branch: "main".into(),
                leading_branch: "main".into(),
                initialized_repo: true,
                seeded_gitignore: true,
                seed_warning: None,
            },
            result: Ok(()),
            status_op_id: None,
        });
        assert!(matches!(
            reaction,
            EventReaction::AddProjectAfterInitialCommit { .. }
        ));
        assert!(!engine.is_in_flight(&InFlightKey::InitialCommit(path)));

        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project.clone());
        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });
        assert!(matches!(reaction, EventReaction::Status(_)));
        assert_eq!(engine.projects[0].current_branch, "main");
        assert_eq!(
            engine.projects[0].branch_status,
            ProjectBranchStatus::Leading
        );
    }

    /// A project stored with a feature branch as its base (added with the
    /// checkout box unticked) and registered in SQLite the way an add leaves it.
    fn project_based_on_feature(engine: &mut Engine) -> Project {
        let mut project = sample_project("p1", "/tmp/p1");
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "feature".to_string();
        engine
            .session_store
            .upsert_project(&crate::engine::project_to_project_config(&project))
            .expect("seed the project row");
        engine.projects.push(project.clone());
        project
    }

    fn stored_base(engine: &Engine) -> Option<String> {
        engine
            .session_store
            .load_projects()
            .expect("load projects")
            .into_iter()
            .find(|p| p.id == "p1")
            .and_then(|p| p.leading_branch)
    }

    fn status_message(reaction: &EventReaction) -> String {
        match reaction {
            EventReaction::Status(update) => update.message.clone(),
            _ => panic!("expected a status reaction"),
        }
    }

    #[test]
    fn checking_out_the_default_branch_makes_it_the_project_base() {
        let (mut engine, _tmp) = test_engine();
        let project = project_based_on_feature(&mut engine);

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });

        assert_eq!(engine.projects[0].leading_branch.as_deref(), Some("main"));
        assert_eq!(stored_base(&engine).as_deref(), Some("main"));
        assert_eq!(
            status_message(&reaction),
            "Checked out \"main\" for project \"p1-name\". New worktrees branch from \"main\" now."
        );
    }

    /// Make SQLite refuse every update to the projects table, the way a full
    /// disk or a locked database would, while reads keep working.
    fn refuse_project_updates(engine: &Engine) {
        rusqlite::Connection::open(&engine.paths.sessions_db_path)
            .expect("second connection")
            .execute_batch(
                "create trigger refuse_updates before update on projects \
                 begin select raise(abort, 'the disk said no'); end;",
            )
            .expect("install the refusing trigger");
    }

    /// The one status a failed save ends in: a sticky error, built from parts,
    /// that never claims the base moved.
    fn unsaved_base_error(reaction: &EventReaction) -> &StatusUpdate {
        let EventReaction::Status(update) = reaction else {
            panic!("expected the save failure as the only status");
        };
        assert_eq!(update.tone, StatusTone::Error);
        assert!(
            update.sticky,
            "the user must fix something outside the toast and run the checkout again"
        );
        assert!(update.segments.is_some(), "the names must travel as parts");
        assert!(
            !update.message.contains("branch from \"main\" now"),
            "{}",
            update.message
        );
        update
    }

    #[test]
    fn a_base_sqlite_refuses_to_save_is_not_adopted_and_the_old_one_is_named() {
        let (mut engine, _tmp) = test_engine();
        let project = project_based_on_feature(&mut engine);
        refuse_project_updates(&engine);

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });

        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature"),
            "memory and disk must agree on the base"
        );
        assert_eq!(stored_base(&engine).as_deref(), Some("feature"));
        assert_eq!(
            engine.projects[0].current_branch, "main",
            "the folder stays on the branch that was checked out"
        );
        let error = unsaved_base_error(&reaction);
        assert!(
            error.message.starts_with(
                "The folder of project \"p1-name\" is on \"main\", but new worktrees still \
                 branch from \"feature\" because dux could not save the new base ("
            ) && error.message.contains("the disk said no")
                && error
                    .message
                    .ends_with("). Check out the default branch again once the problem is fixed."),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_folder_already_on_the_default_branch_whose_base_cannot_be_saved_keeps_the_old_base() {
        let (mut engine, _tmp) = test_engine();
        let project = project_based_on_feature(&mut engine);
        refuse_project_updates(&engine);

        let reaction =
            engine.process_worker_event(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project,
                result: Ok(("main".into(), None)),
                status_op_id: None,
            });

        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
        assert_eq!(stored_base(&engine).as_deref(), Some("feature"));
        let error = unsaved_base_error(&reaction);
        assert!(
            error
                .message
                .contains("new worktrees still branch from \"feature\""),
            "{}",
            error.message
        );
    }

    #[test]
    fn a_base_whose_project_row_is_missing_is_not_reported_as_saved() {
        let (mut engine, _tmp) = test_engine();
        // In memory only: SQLite has no row for this project to update.
        let mut project = sample_project("p1", "/tmp/p1");
        project.leading_branch = Some("feature".to_string());
        engine.projects.push(project.clone());

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });

        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
        let error = unsaved_base_error(&reaction);
        assert!(
            error.message.contains("no project with id")
                && error
                    .message
                    .contains("new worktrees still branch from \"feature\""),
            "{}",
            error.message
        );
    }

    #[test]
    fn an_unsaved_base_with_none_recorded_before_says_none_is_recorded() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/tmp/p1");
        project.leading_branch = None;
        engine.projects.push(project.clone());

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });

        assert_eq!(engine.projects[0].leading_branch, None);
        let error = unsaved_base_error(&reaction);
        assert!(
            error.message.starts_with(
                "The folder of project \"p1-name\" is on \"main\", but dux could not save it \
                 as the base new worktrees branch from ("
            ) && error.message.ends_with(
                "), so the project still has no base branch recorded. Check out the default \
                 branch again once the problem is fixed."
            ),
            "{}",
            error.message
        );
    }

    /// A repository with an `origin` whose default dux cannot resolve: the
    /// stored base may be a feature branch from an unticked add, so it must
    /// not be passed off as "the default branch" and checked out.
    #[test]
    fn an_unresolvable_origin_default_refuses_rather_than_checking_out_the_stored_base() {
        fn git(dir: &std::path::Path, args: &[&str]) {
            let out = crate::test_git::fixture_git()
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?} failed");
        }
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "-b", "main"]);
        git(repo.path(), &["config", "user.name", "t"]);
        git(repo.path(), &["config", "user.email", "t@t"]);
        git(
            repo.path(),
            &["commit", "-q", "--allow-empty", "-m", "init"],
        );
        git(repo.path(), &["branch", "feature"]);
        git(repo.path(), &["switch", "-q", "-c", "other"]);
        // An origin exists, but no origin/HEAD was ever recorded.
        git(
            repo.path(),
            &["remote", "add", "origin", "/nonexistent/origin.git"],
        );

        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", &repo.path().to_string_lossy());
        project.leading_branch = Some("feature".to_string());
        project.current_branch = "other".to_string();
        engine.projects.push(project.clone());

        let (tx, rx) = std::sync::mpsc::channel();
        crate::project_browser::run_checkout_project_default_branch_inspection_job(
            project, &tx, None,
        );
        let reaction = engine.process_worker_event(rx.recv().unwrap());

        assert!(
            !matches!(
                reaction,
                EventReaction::DispatchProjectDefaultBranchCheckout { .. }
            ),
            "the stored base must not be checked out as if it were the default"
        );
        match &reaction {
            EventReaction::Status(update) => assert_eq!(update.tone, StatusTone::Error),
            _ => panic!("expected the refusal status"),
        }
        assert_eq!(
            engine.projects[0].leading_branch.as_deref(),
            Some("feature")
        );
        assert_eq!(
            crate::git::current_branch(repo.path()).unwrap(),
            "other",
            "nothing was checked out"
        );
    }

    #[test]
    fn a_default_branch_checkout_that_keeps_the_base_says_only_what_it_did() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project.clone());

        let reaction =
            engine.process_worker_event(WorkerEvent::NonDefaultBranchCheckoutCompleted {
                action: NonDefaultBranchAction::CheckoutProjectDefault { project },
                target_branch: "main".into(),
                result: Ok(()),
                status_op_id: None,
            });

        assert_eq!(
            status_message(&reaction),
            "Checked out \"main\" for project \"p1-name\"."
        );
    }

    #[test]
    fn a_folder_already_on_the_default_branch_still_makes_it_the_project_base() {
        let (mut engine, _tmp) = test_engine();
        let project = project_based_on_feature(&mut engine);

        let reaction =
            engine.process_worker_event(WorkerEvent::CheckoutProjectDefaultBranchInspected {
                project,
                result: Ok(("main".into(), None)),
                status_op_id: None,
            });

        assert_eq!(engine.projects[0].leading_branch.as_deref(), Some("main"));
        assert_eq!(stored_base(&engine).as_deref(), Some("main"));
        assert_eq!(
            status_message(&reaction),
            "Project \"p1-name\" is already on the leading branch \"main\". New worktrees branch from \"main\" now."
        );
    }

    /// An attach whose save fails with the integration on ends with the save
    /// failure, not "Failed to attach", and still asks for the list that shows it.
    #[test]
    fn an_attach_the_store_cannot_take_says_its_save_failed_and_still_shows_it() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.session_store.run_sql_for_tests(
            "create trigger refuse_pr_writes before insert on session_pull_requests \
             begin select raise(fail, 'disk full'); end; \
             create trigger refuse_pr_deletes before delete on session_pull_requests \
             begin select raise(fail, 'disk full'); end;",
        );
        engine.mark_in_flight(InFlightKey::PrAttach("s1".into()));
        let op = crate::engine::status_op("Resolving PR to attach...".to_string())
            .resolve_in_handler(crate::engine::pr_attach_final);
        let op_id = op.id().to_string();
        engine.pending_pr_attach_ops.insert(op_id.clone(), op);
        engine.open_operation(&op_id, crate::operations::OperationKind::PrAttach);

        let reaction = engine.process_worker_event(WorkerEvent::PullRequestAttachResolved {
            session_id: "s1".into(),
            result: Ok(crate::worker::ResolvedAttachPullRequest {
                host: "github.com".into(),
                owner_repo: "o/r".into(),
                number: 12,
                title: "Pinned".into(),
                state: "OPEN".into(),
                project_remote: None,
            }),
            status_op_id: Some(op_id.clone()),
        });

        let update = match &reaction {
            EventReaction::Multi(parts) => parts
                .iter()
                .find_map(|part| match part {
                    EventReaction::Status(update) => Some(update),
                    _ => None,
                })
                .expect("the attach's final status"),
            EventReaction::Status(update) => update,
            other => panic!("expected a status reaction, got {}", reaction_kind(other)),
        };
        assert!(
            update.message.contains("Could not save the change")
                && update.message.contains("It holds until dux restarts."),
            "{}",
            update.message
        );
        assert!(
            !update.message.starts_with("Failed to attach"),
            "{}",
            update.message
        );
        assert_eq!(update.tone, crate::statusline::StatusTone::Error);
        assert!(
            engine.agent_prs["s1"]
                .iter()
                .any(|row| row.number == 12 && row.attached),
            "the attach holds in memory"
        );
        assert!(
            matches!(
                &reaction,
                EventReaction::Multi(parts)
                    if parts
                        .iter()
                        .any(|part| matches!(part, EventReaction::RebuildLeftItems))
            ),
            "the agent's list is rebuilt, got {}",
            reaction_kind(&reaction)
        );
        // Simulate the status emitter's `finish_by_key` landing right after the
        // reaction: the record must already be settled as `Partial`, not
        // overwritten as `Failed`.
        engine.operations.finish_by_key(
            &op_id,
            update.tone,
            &update.message,
            update.segments.as_deref(),
            std::time::Instant::now(),
        );
        let record = engine
            .operations
            .view(&op_id, std::time::Instant::now())
            .expect("the attach's operation record");
        assert_eq!(
            record.state,
            crate::operations::OperationState::Partial,
            "{record:?}"
        );
        assert!(
            record.message.contains("Could not save the change")
                && record.message.contains("It holds until dux restarts."),
            "{record:?}"
        );
    }

    /// Creating an agent from a pull request whose pin fails to save with the
    /// integration on still reports the save failure as a warning instead of
    /// claiming the agent is linked.
    #[test]
    fn link_created_pull_request_whose_save_fails_with_integration_on_warns() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.session_store.run_sql_for_tests(
            "create trigger refuse_pr_writes before insert on session_pull_requests \
             begin select raise(fail, 'disk full'); end; \
             create trigger refuse_pr_deletes before delete on session_pull_requests \
             begin select raise(fail, 'disk full'); end;",
        );
        let pin = crate::worker::PullRequestPin {
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            number: 42,
            title: "Fix".into(),
            state: "OPEN".into(),
            busy_branch: "feat".into(),
            new_branch: "feat/x".into(),
        };

        let warned = engine
            .link_created_pull_request("s1", &pin)
            .expect_err("a link that could not be saved must warn, not claim linked");
        assert!(
            warned
                .message()
                .starts_with("dux could not link it to PR #42: ")
                && warned.message().contains("Could not save the change")
                && warned.message().contains("It holds until dux restarts.")
                && warned
                    .message()
                    .ends_with(". Attach the pull request to the agent by hand."),
            "{}",
            warned.message()
        );
    }

    #[test]
    fn pull_request_attach_resolution_for_deleted_session_clears_guard() {
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::PrAttach("deleted".into()));
        let reaction = engine.process_worker_event(WorkerEvent::PullRequestAttachResolved {
            session_id: "deleted".into(),
            result: Ok(crate::worker::ResolvedAttachPullRequest {
                host: "github.com".into(),
                owner_repo: "o/r".into(),
                number: 12,
                title: "Gone".into(),
                state: "OPEN".into(),
                project_remote: None,
            }),
            status_op_id: None,
        });

        assert!(!engine.is_in_flight(&InFlightKey::PrAttach("deleted".into())));
        assert!(
            matches!(reaction, EventReaction::Nothing),
            "an answer about an agent that is gone is nobody's news, got {}",
            reaction_kind(&reaction),
        );
    }

    #[test]
    fn a_failed_pull_request_lookup_for_a_deleted_session_says_nothing() {
        // The agent the lookup was for is gone, so the gh failure is about
        // nothing the user can see or act on. Neither surface is told.
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::PrAttach("deleted".into()));

        let reaction = engine.process_worker_event(WorkerEvent::PullRequestAttachResolved {
            session_id: "deleted".into(),
            result: Err("Failed to resolve PR #48 from o/r: no such pull request.".into()),
            status_op_id: None,
        });

        assert!(!engine.is_in_flight(&InFlightKey::PrAttach("deleted".into())));
        assert!(
            matches!(reaction, EventReaction::Nothing),
            "a lookup failure for a deleted agent must reach no surface, got {}",
            reaction_kind(&reaction),
        );
    }

    #[test]
    fn a_failed_pull_request_lookup_for_a_live_session_still_reports() {
        // The other half of the rule: the agent is there, so its user is owed
        // the reason the attach did not happen.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        engine.mark_in_flight(InFlightKey::PrAttach("s1".into()));

        let reaction = engine.process_worker_event(WorkerEvent::PullRequestAttachResolved {
            session_id: "s1".into(),
            result: Err("Failed to resolve PR #48 from o/r: no such pull request.".into()),
            status_op_id: None,
        });

        assert!(matches!(
            reaction,
            EventReaction::Status(StatusUpdate {
                tone: StatusTone::Error,
                ..
            })
        ));
    }

    #[test]
    fn a_discarded_lookup_answer_still_retires_its_spinner() {
        // Saying nothing must not mean leaving the busy up: the thread cannot
        // be killed, so the answer landing is where the operation ends, and it
        // ends with the spinner taken down and no sentence behind it.
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::PrAttach("deleted".into()));
        let op = crate::engine::status_op("Resolving PR to attach...".to_string())
            .resolve_in_handler(crate::engine::pr_attach_final);
        let op_id = op.id().to_string();
        engine.pending_pr_attach_ops.insert(op_id.clone(), op);

        let reaction = engine.process_worker_event(WorkerEvent::PullRequestAttachResolved {
            session_id: "deleted".into(),
            result: Err("Failed to resolve PR #48 from o/r: no such pull request.".into()),
            status_op_id: Some(op_id.clone()),
        });

        assert!(!engine.pending_pr_attach_ops.contains_key(&op_id));
        match reaction {
            EventReaction::ClearStatus(cleared) => assert_eq!(cleared, op_id),
            other => panic!(
                "expected the spinner retired, got {}",
                reaction_kind(&other)
            ),
        }
    }

    #[test]
    fn folder_repo_status_for_deleted_session_clears_probe_without_residue() {
        let (mut engine, _tmp) = test_engine();
        let key = InFlightKey::FolderRepoProbe("deleted".into());
        engine.mark_in_flight(key.clone());

        let reaction = engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
            session_id: "deleted".into(),
            status: crate::git::FolderRepoStatus::WorkingRepo,
            looked: std::time::Instant::now(),
            probe: None,
        });

        assert!(matches!(reaction, EventReaction::Nothing));
        assert!(!engine.is_in_flight(&key));
        assert!(!engine.folder_repo_statuses.contains_key("deleted"));
    }

    #[test]
    fn pr_status_ready_with_pr_upserts_and_records_timestamp() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat");
        // Persist the session row first so the session_prs foreign key
        // constraint on session_id is satisfied when upsert_pr fires from
        // the dispatcher.
        engine
            .session_store
            .upsert_session(&session)
            .expect("seed session");
        engine.sessions.push(session);

        let pr = PrInfo {
            number: 42,
            state: PrState::Open,
            title: "Add feature".to_string(),
            host: "github.com".to_string(),
            owner_repo: "octo/repo".to_string(),
            url: "https://github.com/octo/repo/pull/42".to_string(),
            ..Default::default()
        };
        let reaction =
            engine.process_worker_event(pr_status_ready(vec![("s1".to_string(), Some(pr))]));

        assert!(
            matches!(reaction, EventReaction::RebuildLeftItems),
            "expected RebuildLeftItems, got {}",
            reaction_kind(&reaction),
        );
        assert!(engine.pr_last_checked.contains_key("s1"));

        assert!(engine.shown_pr("s1").is_some());
        let stored = engine.session_store.latest_found_prs_for_tests();
        let row = stored.iter().find(|p| p.session_id == "s1").expect("row");
        assert_eq!(row.pr_number, 42);
        assert_eq!(row.state, "OPEN");
        assert_eq!(row.title, "Add feature");

        // A row carried over from before this table existed was never
        // refreshed and may say OPEN for a pull request long merged; the first
        // refresh puts it right.
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 10,
                host: "github.com".to_string(),
                owner_repo: "octo/repo".to_string(),
                state: "OPEN".to_string(),
                title: "Migrated".to_string(),
                url: String::new(),
            },
            crate::storage::SeededPr::Found,
        );
        engine.github_integration_enabled = true;
        engine.seed_pull_requests_from_store();
        let migrated = |engine: &Engine| {
            engine.agent_prs["s1"]
                .iter()
                .find(|row| row.number == 10)
                .cloned()
                .expect("the migrated row")
        };
        assert_eq!(migrated(&engine).last_refreshed_at, None);
        let reaction = engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                answers: vec![crate::worker::PrSyncAnswer::Refreshed(PrInfo {
                    number: 10,
                    state: PrState::Merged,
                    title: "Migrated".to_string(),
                    host: "github.com".to_string(),
                    owner_repo: "octo/repo".to_string(),
                    url: "https://github.com/octo/repo/pull/10".to_string(),
                    head_branch: Some("old-branch".to_string()),
                    ..Default::default()
                })],
                asked: Vec::new(),
                own_repo: None,
            },
        ]));
        assert!(matches!(reaction, EventReaction::RebuildLeftItems));
        let row = migrated(&engine);
        assert_eq!(row.state, PrState::Merged);
        assert_eq!(row.head_branch.as_deref(), Some("old-branch"));
        assert!(row.last_refreshed_at.is_some());
        let stored = engine.session_store.load_agent_prs_of("s1").unwrap();
        let stored = stored.iter().find(|row| row.number == 10).unwrap();
        assert_eq!(stored.state, PrState::Merged);
        assert_eq!(stored.head_branch.as_deref(), Some("old-branch"));
    }

    #[test]
    fn pr_status_ready_drops_results_for_deleted_sessions_and_keeps_them_across_a_drift() {
        // The PR check is async: its result can land AFTER the session was
        // deleted. Applying it anyway would (a) attempt an sqlite upsert that
        // fails the sessions FOREIGN KEY, logging a scary ERROR on every
        // delete-with-open-PR, and (b) re-insert in-memory PR status and a poll
        // timestamp for a session that does not exist.
        let (mut engine, _tmp) = test_engine();
        let pr = PrInfo {
            number: 7,
            state: PrState::Open,
            title: "stale".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://example".into(),
            ..Default::default()
        };
        // "ghost" is not a session the engine knows (deleted before the
        // result arrived). The result must be dropped whole: no status, no
        // timestamp, no store row, and no changed-flag rebuild.
        let reaction =
            engine.process_worker_event(pr_status_ready(vec![("ghost".to_string(), Some(pr))]));

        assert!(
            matches!(reaction, EventReaction::Nothing),
            "a ghost-only batch changes nothing, got {}",
            reaction_kind(&reaction),
        );
        assert!(engine.shown_pr("ghost").is_none());
        assert!(!engine.pr_last_checked.contains_key("ghost"));
        let stored = engine.session_store.latest_found_prs_for_tests();
        assert!(stored.iter().all(|p| p.session_id != "ghost"));

        // A check in flight while the agent's local branch is renamed asked
        // GitHub about the same branch (a rename never touches the remote, so
        // the pull request still names the old one), and its answer stands.
        let session = sample_session("s1", "p1", "feat/a");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let pr = |number: u64| PrInfo {
            number,
            state: PrState::Open,
            title: format!("PR {number}"),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://example".into(),
            ..Default::default()
        };
        let asked_before_rename = pr_status_ready(vec![("s1".into(), Some(pr(12)))]);
        engine.process_worker_event(WorkerEvent::BranchRenameCompleted {
            session_id: "s1".into(),
            new_branch: "feat/b".into(),
            previous_title: None,
            result: Ok(()),
            status: crate::engine::ResolvedFinal::new(
                "rename:s1",
                crate::engine::Final::info("renamed"),
            ),
        });
        engine.process_worker_event(asked_before_rename);
        assert_eq!(engine.shown_pr("s1").map(|p| p.number), Some(12));

        // One in flight while the agent drifts onto another branch is about
        // the branch it asked under, which is still one of the agent's, so it
        // is kept too.
        let asked_before_drift = pr_status_ready(vec![("s1".into(), Some(pr(13)))]);
        engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s1".to_string(),
            "develop".to_string(),
        )]));
        let reaction = engine.process_worker_event(asked_before_drift);
        assert!(matches!(reaction, EventReaction::RebuildLeftItems));
        let mut numbers: Vec<u64> = engine.agent_prs["s1"].iter().map(|p| p.number).collect();
        numbers.sort_unstable();
        assert_eq!(numbers, vec![12, 13]);

        // An agent that moves from branch-a (open #20) to branch-b (open #12)
        // keeps both, each on its own branch, and the newer one is the one a
        // rename would affect, however the numbers compare.
        let session = sample_session("s2", "p1", "branch-a");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let on = |number: u64, head: &str, created: &str| PrInfo {
            head_branch: Some(head.to_string()),
            gh_created_at: Some(created.parse().unwrap()),
            ..pr(number)
        };
        let on_a = on(20, "branch-a", "2026-11-01T00:00:00Z");
        engine.process_worker_event(pr_status_ready(vec![("s2".into(), Some(on_a.clone()))]));
        engine.process_worker_event(WorkerEvent::branch_sync_moved(vec![(
            "s2".to_string(),
            "branch-b".to_string(),
        )]));
        engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s2".into(),
                asked_at: std::time::Instant::now(),
                answers: vec![
                    crate::worker::PrSyncAnswer::Found(on(12, "branch-b", "2026-11-05T00:00:00Z")),
                    crate::worker::PrSyncAnswer::Refreshed(on_a),
                ],
                asked: Vec::new(),
                own_repo: Some(own_repository("o/r")),
            },
        ]));
        let mut rows: Vec<(u64, Option<String>)> = engine.agent_prs["s2"]
            .iter()
            .map(|p| (p.number, p.head_branch.clone()))
            .collect();
        rows.sort();
        assert_eq!(
            rows,
            vec![
                (12, Some("branch-b".to_string())),
                (20, Some("branch-a".to_string())),
            ]
        );
        assert_eq!(engine.rename_open_pull_request("s2"), Some(12));
    }

    #[test]
    fn deleting_a_session_drops_its_pr_runtime_state() {
        // The delete itself must clear the PR maps so a deleted agent leaves
        // no in-memory PR residue behind (the store rows cascade with the
        // session row).
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project);
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let session_id = "s1".to_string();
        let pr = PrInfo {
            number: 9,
            state: PrState::Open,
            title: "doomed".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://example".into(),
            ..Default::default()
        };
        let mut row = crate::model::AgentPr::found(&pr, chrono::Utc::now());
        row.attached = true;
        engine.agent_prs.insert(session_id.clone(), vec![row]);
        engine
            .pr_last_checked
            .insert(session_id.clone(), Instant::now());

        engine
            .finish_delete_session_memory(&session_id)
            .expect("delete the session");

        assert!(engine.shown_pr(&session_id).is_none());
        assert!(!engine.pr_last_checked.contains_key(&session_id));
        assert!(
            engine.attached_pr(&session_id).is_none(),
            "the in-memory pin must not outlive its session"
        );
    }

    #[test]
    fn the_pr_sync_plan_marks_inactive_agents_and_branches_dux_minted() {
        // The poller's slow clock and the sidebar's Inactive tail must mean the
        // same thing, so the plan carries the sidebar's own verdict.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut live = sample_session("live", "p1", "feat/a");
        live.status = crate::model::SessionStatus::Active;
        let live_created_at = live.created_at;
        let mut detached = sample_session("detached", "p1", "feat/b");
        detached.status = crate::model::SessionStatus::Detached;
        detached
            .workspace
            .as_managed_mut()
            .unwrap()
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        let mut exited = sample_session("exited", "p1", "feat/c");
        exited.status = crate::model::SessionStatus::Exited;
        exited.workspace.as_managed_mut().unwrap().branch_name = "elsewhere".into();
        engine.sessions.extend([live, detached, exited]);

        engine.update_pr_sync_sessions();

        let plan = engine.pr_sync_sessions.lock().unwrap().clone();
        let flag = |id: &str| plan.iter().find(|e| e.session_id == id).map(|e| e.inactive);
        assert_eq!(flag("live"), Some(false));
        assert_eq!(flag("detached"), Some(true));
        assert_eq!(flag("exited"), Some(true));

        // A pull request found by head name is bounded by when dux minted the
        // branch, which only an agent still on its own minted branch has.
        let minted = |id: &str| {
            plan.iter()
                .find(|e| e.session_id == id)
                .map(|e| e.discovery.as_ref().unwrap().current.identity_at)
        };
        assert_eq!(minted("live"), Some(Some(live_created_at)));
        assert_eq!(minted("detached"), Some(None), "branch predates the agent");
        assert_eq!(minted("exited"), Some(None), "moved off its own branch");

        // Every branch the worktree has been on is in the plan, under every
        // name it had, except the project's leading branch; what the last
        // cycle learned about each rides along, and so do the two settings.
        let history_entry = |name: &str| crate::branch_history::BranchHistoryEntry {
            name: name.to_string(),
            born_here: false,
            identity: None,
            tip: None,
            first_seen_at: None,
            former_names: Vec::new(),
        };
        engine.branch_histories.insert(
            "live".to_string(),
            vec![
                crate::branch_history::BranchHistoryEntry {
                    former_names: vec!["feat/a0".to_string()],
                    ..history_entry("feat/a")
                },
                history_entry("main"),
                crate::branch_history::BranchHistoryEntry {
                    identity: Some(crate::branch_history::BranchIdentity {
                        unix: 1_790_000_000,
                        oid: "a".repeat(40),
                    }),
                    tip: Some("b".repeat(40)),
                    former_names: vec!["spike-0".to_string()],
                    ..history_entry("spike")
                },
            ],
        );
        engine.config.ui.pr_history_branches_per_cycle = 99;
        engine.config.ui.pr_settled_recheck_seconds = 600;
        engine.update_pr_sync_sessions();
        let plan = engine.pr_sync_sessions.lock().unwrap().clone();
        let live = plan.iter().find(|e| e.session_id == "live").unwrap();
        let live_disc = live.discovery.as_ref().unwrap();
        assert_eq!(live_disc.current.former_names, vec!["feat/a0".to_string()]);
        let history: Vec<(&str, &[String])> = live_disc
            .history
            .iter()
            .map(|b| (b.name.as_str(), b.former_names.as_slice()))
            .collect();
        assert_eq!(history, vec![("spike", &["spike-0".to_string()][..])]);
        assert_eq!(
            live_disc.history[0].identity_at,
            chrono::DateTime::from_timestamp(1_790_000_000, 0)
        );
        assert_eq!(live_disc.history[0].tip, Some("b".repeat(40)));
        assert_eq!(live_disc.history[0].last_ask, None);
        assert_eq!(live_disc.history_per_cycle, 50, "clamped");
        assert_eq!(live.settled_recheck, chrono::TimeDelta::seconds(600));

        let record = crate::worker::BranchAskRecord {
            at: "2026-11-06T12:00:00Z".parse().unwrap(),
            ref_gone: true,
            returned: Vec::new(),
        };
        engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "live".to_string(),
                asked_at: std::time::Instant::now(),
                answers: Vec::new(),
                asked: vec![("spike".to_string(), record.clone())],
                own_repo: None,
            },
        ]));
        let plan = engine.pr_sync_sessions.lock().unwrap().clone();
        let live = plan.iter().find(|e| e.session_id == "live").unwrap();
        assert_eq!(
            live.discovery.as_ref().unwrap().history[0].last_ask,
            Some(record)
        );
    }

    #[test]
    fn an_agent_returning_from_inactive_is_checked_at_once() {
        // Coming back to life is the moment its user starts reading the badge
        // again, and the slow clock could otherwise leave it hours out of date.
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();
        assert!(
            !engine.is_in_flight(&InFlightKey::PrCheck("s1".into())),
            "sitting in the Inactive tail buys no check"
        );

        engine.sessions[0].status = crate::model::SessionStatus::Active;
        engine.update_pr_sync_sessions();

        assert!(
            engine.is_in_flight(&InFlightKey::PrCheck("s1".into())),
            "leaving the Inactive tail is worth exactly one immediate check"
        );
    }

    #[test]
    fn marking_one_session_status_does_not_rebuild_the_pr_plan() {
        // A rebuild per call would read the pull-request table once per agent
        // through the boot and shutdown loops. The observable: a plan poked out
        // of band stays poked until somebody asks for a rebuild.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();
        engine.pr_sync_sessions.lock().unwrap().clear();

        let moved = engine.mark_session_status("s1", crate::model::SessionStatus::Active);

        assert!(moved, "the status did move, and the caller is told so");
        assert!(
            engine.pr_sync_sessions.lock().unwrap().is_empty(),
            "the rebuild belongs to the caller, so a loop pays for one, not N"
        );
    }

    #[test]
    fn restoring_a_workspace_of_sessions_rebuilds_the_pr_plan_once_at_the_end() {
        // Every restored agent is in the plan when the loop is done, and the
        // loop asked for exactly one rebuild to get there.
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("worktree root");
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        for id in ["s1", "s2", "s3"] {
            let mut session = sample_session(id, "p1", &format!("feat/{id}"));
            if let crate::model::AgentWorkspace::Managed(managed) = &mut session.workspace {
                managed.worktree_path = dir.path().to_string_lossy().to_string();
            }
            session.status = crate::model::SessionStatus::Active;
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }
        engine.pr_sync_sessions.lock().unwrap().clear();

        engine.normalize_restored_sessions();

        let planned: Vec<String> = engine
            .pr_sync_sessions
            .lock()
            .unwrap()
            .iter()
            .map(|entry| entry.session_id.clone())
            .collect();
        assert_eq!(planned, vec!["s1", "s2", "s3"]);
        assert!(
            engine
                .pr_sync_sessions
                .lock()
                .unwrap()
                .iter()
                .all(|entry| entry.inactive),
            "boot leaves every restored agent in the Inactive tail"
        );
    }

    #[test]
    fn a_return_check_is_skipped_when_a_batch_just_answered_for_that_agent() {
        // The debounce guards a burst of status flips landing after a batch's
        // answers were applied and stamped every agent in it: the re-arm path
        // that seeds, replans and refreshes together. Boot is not guarded, since
        // its refresh is asynchronous and has stamped nothing by the flip.
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();
        // A batch's answers have just landed and stamped it.
        engine
            .pr_last_checked
            .insert("s1".to_string(), Instant::now());

        engine.sessions[0].status = crate::model::SessionStatus::Active;
        engine.update_pr_sync_sessions();

        assert!(!engine.is_in_flight(&InFlightKey::PrCheck("s1".into())));
    }

    #[test]
    fn a_refused_return_check_is_owed_and_retried_on_the_next_rebuild() {
        // Coming back while GitHub is unavailable is the common case: the check
        // is refused, and without an owed set the badge would stay as stale as
        // the slow clock left it until something else asked.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();

        // gh is not available, so the return check cannot be dispatched.
        engine.sessions[0].status = crate::model::SessionStatus::Active;
        engine.update_pr_sync_sessions();
        assert!(
            engine.pr_return_checks_owed.contains("s1"),
            "a refused check is owed, not forgotten"
        );
        assert!(!engine.is_in_flight(&InFlightKey::PrCheck("s1".into())));

        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.update_pr_sync_sessions();

        assert!(engine.is_in_flight(&InFlightKey::PrCheck("s1".into())));
        assert!(
            engine.pr_return_checks_owed.is_empty(),
            "owed once, then let go: the agent is active and the ordinary poll has it"
        );
    }

    #[test]
    fn an_owed_return_check_is_let_go_after_one_retry() {
        // The retry is one attempt, not a queue nobody drains: still refused,
        // still dropped.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();
        engine.sessions[0].status = crate::model::SessionStatus::Active;
        engine.update_pr_sync_sessions();
        assert!(engine.pr_return_checks_owed.contains("s1"));

        // gh is still unavailable.
        engine.update_pr_sync_sessions();

        assert!(engine.pr_return_checks_owed.is_empty());
    }

    #[test]
    fn a_deleted_agent_is_not_mistaken_for_one_returning_from_inactive() {
        // It left the Inactive set by ceasing to exist, which is not a return.
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut session = sample_session("s1", "p1", "feat/a");
        session.status = crate::model::SessionStatus::Detached;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();

        engine
            .finish_delete_session_memory("s1")
            .expect("delete the session");

        assert!(!engine.is_in_flight(&InFlightKey::PrCheck("s1".into())));
    }

    #[test]
    fn deleting_a_session_takes_it_out_of_the_pr_sync_plan() {
        // The periodic poller reads the shared plan every cycle, so a plan that
        // still names a deleted agent keeps asking GitHub about its pull
        // request for as long as dux runs.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.update_pr_sync_sessions();
        assert_eq!(
            engine.pr_sync_sessions.lock().unwrap().len(),
            1,
            "the live agent is in the plan to begin with"
        );

        engine
            .finish_delete_session_memory("s1")
            .expect("delete the session");

        assert!(
            engine.pr_sync_sessions.lock().unwrap().is_empty(),
            "a deleted agent must leave the plan before the next poll cycle reads it"
        );
    }

    #[test]
    fn pr_status_ready_none_keeps_what_is_known_and_records_timestamps() {
        let (mut engine, _tmp) = test_engine();
        // Results only apply to sessions the engine still knows (late results
        // for deleted sessions are dropped), so s1/s2 must exist.
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat/a"));
        engine.sessions.push(sample_session("s2", "p1", "feat/b"));
        // s1 has a pull request an empty answer must not take away: no answer
        // proves a pull request is not the agent's. Both ids still get a
        // timestamp in `pr_last_checked`.
        let pr = PrInfo {
            number: 1,
            state: PrState::Open,
            title: "x".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://example".into(),
            ..Default::default()
        };
        engine.agent_prs.insert(
            "s1".to_string(),
            vec![crate::model::AgentPr::found(&pr, chrono::Utc::now())],
        );

        let reaction = engine.process_worker_event(pr_status_ready(vec![
            ("s1".to_string(), None),
            ("s2".to_string(), None),
        ]));

        assert!(
            matches!(reaction, EventReaction::Nothing),
            "expected Nothing, got {}",
            reaction_kind(&reaction),
        );
        assert_eq!(engine.shown_pr("s1").map(|pr| pr.number), Some(1));
        assert!(engine.pr_last_checked.contains_key("s1"));
        assert!(engine.pr_last_checked.contains_key("s2"));
    }

    #[test]
    fn pr_status_ready_unchanged_writes_timestamp_and_returns_nothing() {
        let (mut engine, _tmp) = test_engine();
        // s1 must exist for its result to apply at all (ghost results drop).
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat/a"));
        // No pull request known; sending None for s1 leaves changed=false.
        let reaction = engine.process_worker_event(pr_status_ready(vec![("s1".to_string(), None)]));

        assert!(
            matches!(reaction, EventReaction::Nothing),
            "expected Nothing, got {}",
            reaction_kind(&reaction),
        );
        assert!(engine.pr_last_checked.contains_key("s1"));

        // A refresh that says what the row already says is only bookkeeping:
        // when GitHub answered is stored, and nothing an agent shows moves.
        let pr = PrInfo {
            number: 1,
            state: PrState::Open,
            title: "x".into(),
            host: "github.com".into(),
            owner_repo: "o/r".into(),
            url: "https://github.com/o/r/pull/1".into(),
            ..Default::default()
        };
        engine.process_worker_event(pr_status_ready(vec![("s1".to_string(), Some(pr.clone()))]));
        let revision = engine.pr_revision.get("s1").copied();
        // The plan the next cycle reads holds the row as of an hour ago, so a
        // refresh that only stamps the answer must still reach it, or the
        // row's cadence is judged on a stale stamp.
        let an_hour_ago = Utc::now() - chrono::TimeDelta::hours(1);
        engine.agent_prs.get_mut("s1").unwrap()[0].last_refreshed_at = Some(an_hour_ago);
        engine.write_pr_sync_plan();
        let reaction = engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                answers: vec![crate::worker::PrSyncAnswer::Refreshed(pr)],
                asked: Vec::new(),
                own_repo: None,
            },
        ]));
        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(engine.pr_revision.get("s1").copied(), revision);
        let planned = engine.pr_sync_sessions.lock().unwrap()[0].known[0].last_refreshed_at;
        assert!(
            planned.is_some_and(|at| at > an_hour_ago),
            "the plan carries the new stamp, got {planned:?}"
        );

        // A refresh GitHub answered null for (the pull request or its
        // repository gone) keeps what the row knew and stamps that it asked,
        // so the row waits for its cadence instead of being asked every cycle.
        let before = engine.agent_prs["s1"][0].clone();
        engine.agent_prs.get_mut("s1").unwrap()[0].last_refreshed_at = Some(an_hour_ago);
        let reaction = engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
            crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                answers: vec![crate::worker::PrSyncAnswer::Unanswered(
                    crate::model::PrKey::new("github.com", "o/r", 1),
                )],
                asked: Vec::new(),
                own_repo: None,
            },
        ]));
        assert!(matches!(reaction, EventReaction::Nothing));
        let row = &engine.agent_prs["s1"][0];
        assert!(row.last_refreshed_at.is_some_and(|at| at > an_hour_ago));
        assert_eq!((&row.state, &row.title), (&before.state, &before.title));
        let stored = engine.session_store.load_agent_prs_of("s1").unwrap();
        assert!(
            stored[0]
                .last_refreshed_at
                .is_some_and(|at| at > an_hour_ago)
        );
    }

    /// A pull request the user attached from another repository is refreshed
    /// by its number like any other, and a refresh never claims the sync found
    /// it: a later detach leaves nothing of it behind, and a refresh asked
    /// before the detach that answers after it does not bring it back.
    #[test]
    fn a_refreshed_attachment_is_never_marked_found_and_a_detach_leaves_nothing() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        let session = sample_session("s1", "p1", "feat");
        engine
            .session_store
            .upsert_session(&session)
            .expect("seed session");
        engine.sessions.push(session);
        engine.process_worker_event(pr_status_ready(vec![(
            "s1".to_string(),
            Some(PrInfo {
                number: 50,
                state: PrState::Open,
                title: "Found".to_string(),
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                url: "https://github.com/o/r/pull/50".to_string(),
                ..Default::default()
            }),
        )]));
        engine
            .apply_pr_attach("s1", "github.com", "acme/infra", 77, "Pinned", "CLOSED", "")
            .expect("attach the other repository's pull request");

        let reopened = PrInfo {
            number: 77,
            state: PrState::Open,
            title: "Pinned".to_string(),
            host: "github.com".to_string(),
            owner_repo: "acme/infra".to_string(),
            url: "https://github.com/acme/infra/pull/77".to_string(),
            ..Default::default()
        };
        let refresh = |info: &PrInfo| {
            WorkerEvent::PrStatusReady(vec![crate::worker::PrStatusResult {
                session_id: "s1".to_string(),
                asked_at: std::time::Instant::now(),
                answers: vec![crate::worker::PrSyncAnswer::Refreshed(info.clone())],
                asked: Vec::new(),
                own_repo: None,
            }])
        };
        let reaction = engine.process_worker_event(refresh(&reopened));

        assert!(matches!(reaction, EventReaction::RebuildLeftItems));
        let row = engine.attached_pr("s1").expect("still attached");
        assert_eq!(row.state, PrState::Open, "the reopen is noticed");
        assert!(!row.found, "a refresh is not a discovery");
        assert_eq!(
            engine.session_store.attached_prs_for_tests()[0].state,
            "OPEN"
        );

        engine
            .detach_pull_request(
                "s1",
                &crate::model::PrKey::new("github.com", "acme/infra", 77),
            )
            .expect("detach");
        let entries = engine.pr_sync_sessions.lock().unwrap().clone();
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].known.iter().all(|row| row.number != 77),
            "the detached pull request is gone from the next cycle, got {:?}",
            entries[0].known,
        );

        engine.process_worker_event(refresh(&reopened));
        let numbers =
            |rows: &[crate::model::AgentPr]| rows.iter().map(|row| row.number).collect::<Vec<_>>();
        assert_eq!(numbers(&engine.agent_prs["s1"]), vec![50]);
        assert_eq!(
            numbers(&engine.session_store.load_agent_prs_of("s1").unwrap()),
            vec![50]
        );
    }

    /// An agent that had detection switched off before pull requests were
    /// kept per row records what discovery finds later out of sight when
    /// GitHub opened it before the upgrade, or nobody can say when, and in
    /// sight when it was opened after.
    #[test]
    fn a_pull_request_found_for_an_agent_detached_before_the_upgrade_is_kept_out_of_sight() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;
        let session = sample_session("s1", "p1", "feat");
        engine
            .session_store
            .upsert_session(&session)
            .expect("seed session");
        engine.sessions.push(session);
        let migrated = crate::model::PrPrefs {
            hide_created_before: Some(Utc::now()),
            ..Default::default()
        };
        engine
            .session_store
            .replace_agent_prs("s1", &[], &migrated)
            .unwrap();
        engine.seed_pull_requests_from_store();

        let late = PrInfo {
            number: 12,
            state: PrState::Open,
            title: "Detected while the detach was landing".to_string(),
            host: "github.com".to_string(),
            owner_repo: "o/r".to_string(),
            url: "https://github.com/o/r/pull/12".to_string(),
            ..Default::default()
        };
        engine.process_worker_event(pr_status_ready(vec![("s1".to_string(), Some(late))]));

        assert!(
            engine.shown_pr("s1").is_none(),
            "one with no opening time does not badge the agent"
        );
        let rows = engine.session_store.load_agent_prs_of("s1").unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].hidden, "it is kept, out of sight");

        // Opened before the upgrade: out of sight. Opened after it: shown.
        let cutoff = engine.pr_prefs["s1"]
            .hide_created_before
            .expect("the imported cutoff");
        let opened = |number: u64, at: chrono::DateTime<Utc>| PrInfo {
            number,
            state: PrState::Open,
            title: format!("PR {number}"),
            host: "github.com".to_string(),
            owner_repo: "o/r".to_string(),
            url: format!("https://github.com/o/r/pull/{number}"),
            gh_created_at: Some(at),
            ..Default::default()
        };
        let cycle = |engine: &mut Engine| {
            engine.process_worker_event(WorkerEvent::PrStatusReady(vec![
                crate::worker::PrStatusResult {
                    session_id: "s1".to_string(),
                    asked_at: std::time::Instant::now(),
                    answers: vec![
                        crate::worker::PrSyncAnswer::Found(opened(
                            20,
                            cutoff - chrono::TimeDelta::days(1),
                        )),
                        crate::worker::PrSyncAnswer::Found(opened(
                            21,
                            cutoff + chrono::TimeDelta::hours(1),
                        )),
                    ],
                    asked: Vec::new(),
                    own_repo: None,
                },
            ]));
        };
        cycle(&mut engine);
        let hidden = |engine: &Engine, number: u64| {
            engine.agent_prs["s1"]
                .iter()
                .find(|row| row.number == number)
                .map(|row| row.hidden)
        };
        assert_eq!(hidden(&engine, 20), Some(true));
        assert_eq!(hidden(&engine, 21), Some(false));
        assert_eq!(engine.shown_pr("s1").map(|row| row.number), Some(21));

        // Shown again by the user, it stays shown however often it is found.
        let mut rows = engine.agent_prs["s1"].clone();
        for row in &mut rows {
            row.hidden = false;
        }
        let prefs = engine.pr_prefs["s1"].clone();
        engine
            .session_store
            .replace_agent_prs("s1", &rows, &prefs)
            .unwrap();
        engine.set_agent_prs("s1", rows);
        cycle(&mut engine);
        cycle(&mut engine);
        assert_eq!(hidden(&engine, 20), Some(false));
        assert!(
            engine
                .session_store
                .load_agent_prs_of("s1")
                .unwrap()
                .iter()
                .all(|row| !row.hidden)
        );
    }

    // ── WorktreeRemoveCompleted ──────────────────────────────────────────

    #[test]
    fn worktree_remove_completed_ok_clears_state_and_returns_busy_message() {
        let (mut engine, _tmp) = test_engine();
        engine.pending_deletions.insert("s1".to_string());
        engine.deletion_busy_messages.insert(
            "s1".to_string(),
            "Deleting agent \"s1\"…".to_string().into(),
        );

        let reaction = engine.process_worker_event(WorkerEvent::WorktreeRemoveCompleted {
            session_id: "s1".to_string(),
            result: Ok(crate::engine::RemovedBranches::Deleted(
                crate::git::RemoveResult {
                    branch: crate::git::BranchDeletion::AlreadyGone,
                    initial_branch: None,
                },
            )),
            kept_reason: None,
        });

        assert!(!engine.pending_deletions.contains("s1"));
        assert!(!engine.deletion_busy_messages.contains_key("s1"));

        match reaction {
            EventReaction::WorktreeRemoveSucceeded {
                session_id,
                branches,
                our_busy_message,
            } => {
                assert_eq!(session_id, "s1");
                let crate::engine::RemovedBranches::Deleted(branches) = branches else {
                    panic!("a created-by-dux agent's branches are deleted, not kept");
                };
                assert_eq!(branches.branch, crate::git::BranchDeletion::AlreadyGone);
                assert_eq!(our_busy_message.as_deref(), Some("Deleting agent \"s1\"…"));
            }
            other => panic!(
                "expected WorktreeRemoveSucceeded, got {}",
                reaction_kind(&other)
            ),
        }
    }

    #[test]
    fn worktree_remove_completed_err_still_clears_state() {
        let (mut engine, _tmp) = test_engine();
        engine.pending_deletions.insert("s1".to_string());
        engine
            .deletion_busy_messages
            .insert("s1".to_string(), "busy".to_string().into());

        let reaction = engine.process_worker_event(WorkerEvent::WorktreeRemoveCompleted {
            session_id: "s1".to_string(),
            result: Err(StatusText::plain("git failed")),
            kept_reason: None,
        });

        // Even on Err, both maps must be cleaned up.
        assert!(!engine.pending_deletions.contains("s1"));
        assert!(!engine.deletion_busy_messages.contains_key("s1"));

        match reaction {
            EventReaction::WorktreeRemoveFailed {
                session_id,
                message,
            } => {
                assert_eq!(session_id, "s1");
                assert_eq!(message, "git failed");
            }
            other => panic!(
                "expected WorktreeRemoveFailed, got {}",
                reaction_kind(&other)
            ),
        }
    }

    /// A project deletion's worktree kept because another filesystem is
    /// mounted inside it carries the refusal's own sentence, which names the
    /// mount and says to unmount it, and the final adds no "delete it
    /// yourself" that would delete into the mount.
    #[test]
    fn a_project_deletion_final_carries_the_mount_refusal() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = crate::engine::test_support::repo(tmp.path());
        let worktree = repo.join("wt-feat");
        git(
            &repo,
            &["worktree", "add", "-b", "feat", worktree.to_str().unwrap()],
        );
        std::fs::create_dir_all(worktree.join("deep/mnt")).unwrap();
        std::fs::write(worktree.join("deep/mnt/theirs.txt"), "keep").unwrap();
        let err = {
            let _mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);
            crate::git::remove_worktree_keep_branch(&repo, &worktree)
                .expect_err("a worktree with a mount inside it is kept")
        };
        let reason = classify_removal_error(RemovalPlace::CreatedFolder, &err);
        let outcome = crate::engine::ProjectDeletionOutcome {
            refused: None,
            project_name: "demo".into(),
            agents: 1,
            failures: vec![(worktree.to_string_lossy().into_owned(), reason)],
            removed: 0,
            kept_holding: Vec::new(),
            kept_own: Vec::new(),
            persist_failure: None,
        };
        let crate::engine::Final::Message { text, sticky, .. } =
            crate::engine::project_deletion_final(&outcome)
        else {
            panic!("a kept worktree is a message");
        };
        assert!(
            text.contains(&worktree.join("deep/mnt").display().to_string()),
            "{text}"
        );
        assert!(
            text.contains("another filesystem is mounted inside it"),
            "{text}"
        );
        assert!(text.contains("Unmount it and try again"), "{text}");
        assert!(
            !text.contains("Delete each folder yourself"),
            "the folder must not be deleted into the mount: {text}"
        );
        assert!(sticky);
        assert!(worktree.join("deep/mnt/theirs.txt").exists());
    }

    // ── CreateAgentFailed ────────────────────────────────────────────────

    #[test]
    fn a_started_operation_is_live_until_its_final_reaches_the_status_controller() {
        // The two halves of liveness on one operation: the engine registers the
        // key where the work starts and the surface's controller retires it when
        // the final lands, so no registry is read in between.
        let (mut engine, _tmp) = test_engine();
        let mut status = crate::statusline::KeyedStatusController::emitting_finals()
            .with_live_keys(engine.live_status_keys.clone());
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |o: &crate::engine::CreateLaunchOutcome| match o {
                crate::engine::CreateLaunchOutcome::Failed { message, .. } => {
                    crate::engine::Final::error(message.clone())
                }
                _ => crate::engine::Final::clear(),
            },
        );
        let op_id = op.id().to_string();
        assert!(
            !engine.status_op_is_live(&op_id),
            "nothing is registered yet"
        );

        let pending = engine.begin_status_op(&op);
        engine.pending_create_ops.insert(op_id.clone(), op);
        assert!(engine.status_op_is_live(&op_id));
        assert!(
            !engine.status_op_is_live("some-other-op"),
            "liveness is per key, never a blanket yes"
        );
        status.set(
            std::time::Instant::now(),
            pending.key.clone(),
            pending.tone,
            pending.message.clone(),
        );
        assert!(
            engine.status_op_is_live(&op_id),
            "showing the busy must not retire it"
        );

        let reaction = engine.process_worker_event(WorkerEvent::CreateAgentFailed {
            status_op_id: op_id.clone(),
            attempted_name: None,
            message: "nope".to_string().into(),
        });
        let final_status = unwrap_status(reaction);
        status.set(
            std::time::Instant::now(),
            final_status.key.clone(),
            final_status.tone,
            final_status.message.clone(),
        );
        assert!(
            !engine.status_op_is_live(&op_id),
            "the final retired the key, so nothing keeps the spinner alive"
        );
    }

    #[test]
    fn create_agent_failed_flips_inflight_and_resolves_the_op_error() {
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::CreateAgent);
        // Stash a create op as the dispatch would; the failure resolves it to a
        // same-key error final.
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |o: &crate::engine::CreateLaunchOutcome| match o {
                crate::engine::CreateLaunchOutcome::Failed { message, .. } => {
                    crate::engine::Final::error(message.clone())
                }
                _ => crate::engine::Final::clear(),
            },
        );
        let op_id = op.id().to_string();
        engine.pending_create_ops.insert(op_id.clone(), op);

        let reaction = engine.process_worker_event(WorkerEvent::CreateAgentFailed {
            status_op_id: op_id.clone(),
            attempted_name: None,
            message: "nope".to_string().into(),
        });

        assert!(!engine.is_in_flight(&InFlightKey::CreateAgent));
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Error);
        assert_eq!(status.message, "nope");
        // The failure carries the op's opaque id so the web replaces the
        // "Creating a new agent…" loading toast in place, and the op is consumed.
        assert_eq!(status.key.as_deref(), Some(op_id.as_str()));
        assert!(engine.pending_create_ops.is_empty());
    }

    #[test]
    fn created_session_correlation_resolves_and_prunes() {
        use std::time::{Duration, Instant};

        let (mut engine, _tmp) = test_engine();
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine.sessions.push(sample_session("s2", "p1", "feat2"));
        engine.open_operation("op-1", crate::operations::OperationKind::AgentCreate);

        // Recording an op→session pair makes it resolvable by op id.
        engine.record_created_session("op-1".to_string(), "s1".to_string());
        assert_eq!(
            engine.created_session_for_op("op-1"),
            Some("s1".to_string())
        );
        // A followed create holds the agent it made until its record finishes.
        let refused = engine
            .apply_wire(crate::wire::WireCommand::DeleteSession {
                branches: None,
                session_id: "s1".to_string(),
                delete_worktree: false,
                delete_branch: None,
                delete_folder: None,
            })
            .expect_err("the create still holds its agent");
        assert!(refused.to_string().contains("op-1"), "{refused}");
        assert_eq!(engine.created_session_for_op("missing"), None);

        // An entry whose session no longer exists is pruned on the next insert,
        // so the map cannot accumulate dead entries on a long-running server.
        engine.record_created_session("op-ghost".to_string(), "gone".to_string());
        engine.record_created_session("op-2".to_string(), "s2".to_string());
        assert_eq!(engine.created_session_for_op("op-ghost"), None);
        assert_eq!(
            engine.created_session_for_op("op-2"),
            Some("s2".to_string())
        );

        // An entry past the TTL reads as absent even before its prune.
        engine.created_session_by_op.insert(
            "op-stale".to_string(),
            (
                "s1".to_string(),
                Instant::now()
                    .checked_sub(crate::engine::CREATED_SESSION_TTL + Duration::from_secs(1))
                    .expect("the monotonic clock reads later than the rewind"),
            ),
        );
        assert_eq!(engine.created_session_for_op("op-stale"), None);
    }

    #[test]
    fn create_agent_progress_re_emits_a_busy_on_the_op_id() {
        // The progress event re-emits a busy on the create op's opaque id without
        // consuming the op, so the dispatch busy and every progress render as one
        // in-place toast that the final dismisses.
        let (mut engine, _tmp) = test_engine();
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |_: &crate::engine::CreateLaunchOutcome| crate::engine::Final::clear(),
        );
        let op_id = op.id().to_string();
        engine.pending_create_ops.insert(op_id.clone(), op);

        let reaction = engine.process_worker_event(WorkerEvent::CreateAgentProgress {
            status_op_id: op_id.clone(),
            message: "Launching codex in a fresh session...".to_string().into(),
        });

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Busy);
        assert_eq!(status.key.as_deref(), Some(op_id.as_str()));
        assert!(engine.pending_create_ops.contains_key(&op_id));
    }

    #[test]
    fn create_progress_busy_is_dismissed_by_the_keyed_failure() {
        // End-to-end on the keyed controller: a busy progress on the op's id
        // followed by a keyed error on the SAME id replaces it in place, so the
        // controller never strands a busy entry (and the web toast is reused,
        // not duplicated).
        use crate::statusline::{KeyedStatusController, StatusTone as Tone};
        use std::time::{Duration, Instant};

        let now = Instant::now();
        let mut controller = KeyedStatusController::with_clear_after(Duration::from_secs(6));

        // Drive a real op end-to-end so the progress and the failure share its id.
        let (mut engine, _tmp) = test_engine();
        let op = crate::engine::status_op("Creating a new agent\u{2026}").resolve_in_handler(
            |o: &crate::engine::CreateLaunchOutcome| match o {
                crate::engine::CreateLaunchOutcome::Failed { message, .. } => {
                    crate::engine::Final::error(message.clone())
                }
                _ => crate::engine::Final::clear(),
            },
        );
        let op_id = op.id().to_string();
        engine.pending_create_ops.insert(op_id.clone(), op);

        let progress = unwrap_status(
            engine.process_worker_event(WorkerEvent::CreateAgentProgress {
                status_op_id: op_id.clone(),
                message: "Attaching to existing branch \"x\" for project \"y\"..."
                    .to_string()
                    .into(),
            }),
        );
        controller.set(now, progress.key.clone(), Tone::Busy, progress.message);
        assert_eq!(controller.snapshot().len(), 1);
        assert_eq!(controller.snapshot()[0].tone, "busy");

        let failure = engine.process_worker_event(WorkerEvent::CreateAgentFailed {
            status_op_id: op_id.clone(),
            attempted_name: None,
            message: "Failed to create a new worktree.".to_string().into(),
        });
        let failure = unwrap_status(failure);
        controller.set(now, failure.key.clone(), Tone::Error, failure.message);
        // Still one entry on the same id: the busy was replaced, not stacked.
        let snap = controller.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].key.as_deref(), Some(op_id.as_str()));
        assert_eq!(snap[0].tone, "error");
    }

    // ── process_agent_launch_failed + detach_conflicting_worktree_session ──

    fn make_failed_data(
        session_id: &str,
        branch: &str,
        kind: AgentLaunchKind,
        message: &str,
    ) -> AgentLaunchFailedData {
        let session = sample_session(session_id, "project-1", branch);
        AgentLaunchFailedData {
            request: AgentLaunchRequest {
                tab_id: session.slot_tab_id().to_owned(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                resume: false,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
                pty_size: (24, 80),
                scrollback_lines: 1000,
                kind,
                wants_fullscreen: false,
                status_quiet: QuietSurfaces::LOUD,
            },
            message: message.to_string().into(),
        }
    }

    /// A launch that lands on a tab a live process already holds keeps the
    /// RUNNING child and drops the new one. The dispatch chokepoint refuses this
    /// launch before it is ever spawned; this is the backstop that makes sure no
    /// path can still displace a working agent silently.
    #[test]
    fn a_launched_provider_never_displaces_a_live_one() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("dir");
        let spawn_cat = || {
            crate::pty::PtyClient::spawn_with_env("cat", &[], dir.path(), 24, 80, 100, &[])
                .expect("spawn cat")
        };
        let tab = TabId::new("s1-slot");
        let running = spawn_cat();
        let running_pid = running.child_process_id();
        engine.providers.insert(tab.clone(), running);

        let latecomer = spawn_cat();
        let latecomer_pid = latecomer.child_process_id();
        assert_ne!(
            running_pid, latecomer_pid,
            "the two children must be distinguishable for this test to say anything"
        );
        let inserted = engine.insert_launched_provider(&tab, latecomer);

        assert_eq!(
            inserted,
            LaunchedProviderInsert::Dropped,
            "the outcome is what the caller's follow-up bookkeeping keys on"
        );
        assert_eq!(
            engine
                .providers
                .get(tab.as_ref_id())
                .and_then(crate::pty::PtyClient::child_process_id),
            running_pid,
            "the live child must survive a launch that landed on top of it"
        );
    }

    /// A program that prints back what it reads, listening to its status as an
    /// agent's launch does.
    fn status_echo(dir: &std::path::Path) -> crate::pty::PtyClient {
        let client = crate::pty::PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &[
                "-c".to_string(),
                "stty -echo; printf ready; exec cat".to_string(),
            ],
            dir,
            24,
            80,
            100,
            crate::pty::PtySpawnOptions {
                env: &[],
                track_agent_signals: true,
                conversation_reports_of: None,
                answers_status_question: true,
                identity: &crate::term_identity::TerminalIdentity::default(),
                agent_environment: None,
            },
        )
        .expect("spawn sh");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !client.has_output() {
            assert!(std::time::Instant::now() < deadline, "it never started");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        client
    }

    #[test]
    fn a_relaunched_tab_starts_with_nothing_its_run_before_reported() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("dir");
        let tab = TabId::new("s1-slot");
        let first = status_echo(dir.path());
        let seen = first.program_status().generation();
        first
            .write_bytes(b"\x1b]7501;state=working\x07\n")
            .expect("type");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while first.program_status().generation() == seen {
            assert!(std::time::Instant::now() < deadline, "no report");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        engine.providers.insert(tab.clone(), first);
        engine.poll_agent_signals();
        assert!(engine.is_agent_streaming(tab.as_str()));

        let first = engine.providers.get_mut(&tab).expect("the first run");
        first.write_bytes(b"\x04").expect("end its input");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !first.is_exited() {
            assert!(std::time::Instant::now() < deadline, "it never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let inserted = engine.insert_launched_provider(&tab, status_echo(dir.path()));
        assert_eq!(inserted, LaunchedProviderInsert::Kept);
        engine.note_agent_viewed(tab.as_str());
        assert!(
            !engine.is_agent_streaming(tab.as_str()),
            "the run before said working; the new one has said nothing"
        );
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    #[test]
    fn a_finished_turn_the_guess_carries_goes_with_the_run_before() {
        let (mut engine, _tmp) = test_engine();
        engine.config.ui.attention_indicator = true;
        let dir = tempfile::tempdir().expect("dir");
        let tab = TabId::new("s1-slot");
        engine
            .providers
            .insert(tab.clone(), status_echo(dir.path()));
        let say = |engine: &Engine, body: &str| {
            let client = engine.providers.get(&tab).expect("the run");
            let seen = client.program_status().generation();
            client
                .write_bytes(format!("\x1b]7501;{body}\x07\n").as_bytes())
                .expect("type");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while client.program_status().generation() == seen {
                assert!(std::time::Instant::now() < deadline, "no report of {body}");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        say(&engine, "state=working");
        engine.poll_agent_signals();
        say(&engine, "state=clear");
        engine.poll_agent_signals();
        assert!(
            engine.tab_needs_attention(tab.as_str()),
            "the guess carries it"
        );

        let first = engine.providers.get_mut(&tab).expect("the first run");
        first.write_bytes(b"\x04").expect("end its input");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !first.is_exited() {
            assert!(std::time::Instant::now() < deadline, "it never ended");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        engine.poll_agent_signals();
        assert!(
            engine.tab_needs_attention(tab.as_str()),
            "an ended run nobody relaunched says what it said"
        );

        let inserted = engine.insert_launched_provider(&tab, status_echo(dir.path()));
        assert_eq!(inserted, LaunchedProviderInsert::Kept);
        assert!(
            !engine.tab_needs_attention(tab.as_str()),
            "the new run has finished nothing"
        );
        if let Some(client) = engine.providers.remove(&tab) {
            client.terminate();
        }
    }

    /// An agent retargeted while its launch is in flight runs what the launch
    /// started, and the pin says so: the comparison is with the agent as it is
    /// when the launch lands, not as it was when the launch began.
    #[test]
    fn a_launch_pins_what_it_started_when_the_agent_was_retargeted_meanwhile() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("dir");
        let session = sample_session("s1", "project-1", "feat/x");
        let tab = session.slot_tab_id().to_owned();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session.clone());
        engine
            .change_agent_provider("s1", &crate::model::ProviderKind::new("codex"))
            .expect("retarget mid-launch");
        let client =
            crate::pty::PtyClient::spawn_with_env("cat", &[], dir.path(), 24, 80, 100, &[])
                .expect("spawn cat");
        let data = AgentLaunchReadyData {
            spawn_ticket: None,
            held_back: None,
            request: AgentLaunchRequest {
                tab_id: tab.clone(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                resume: false,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
                pty_size: (24, 80),
                scrollback_lines: 1000,
                kind: AgentLaunchKind::Reconnect {
                    status_message: crate::status_text::StatusText::default(),
                },
                wants_fullscreen: false,
                status_quiet: QuietSurfaces::LOUD,
            },
            client,
        };
        let _ = engine.process_agent_launch_ready(data);
        let pinned = engine
            .running_provider_pins
            .get(tab.as_ref_id())
            .map(|p| p.as_str().to_string());
        engine.providers.remove(tab.as_ref_id());
        assert_eq!(pinned.as_deref(), Some("claude"));
    }

    /// A launch whose client is dropped arms no resume-fallback candidate: the
    /// candidate is about the process that was launched, which is gone, while
    /// the child left in the tab is the old one. Left armed, a quiet survivor
    /// was read as a hung resume and the sweep killed a healthy agent.
    #[test]
    fn a_dropped_launch_arms_no_resume_fallback_and_leaves_the_survivor_running() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("dir");
        let spawn_cat = || {
            crate::pty::PtyClient::spawn_with_env("cat", &[], dir.path(), 24, 80, 100, &[])
                .expect("spawn cat")
        };
        let session = sample_session("s1", "project-1", "feat/x");
        let tab = session.slot_tab_id().to_owned();
        engine.sessions.push(session.clone());

        let running = spawn_cat();
        let running_pid = running.child_process_id();
        engine.providers.insert(tab.clone(), running);

        let latecomer = spawn_cat();
        assert_ne!(
            running_pid,
            latecomer.child_process_id(),
            "the two children must be distinguishable for this test to say anything"
        );
        let data = AgentLaunchReadyData {
            spawn_ticket: None,
            held_back: None,
            request: AgentLaunchRequest {
                tab_id: tab.clone(),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                // The launch this drop is about is the one kind that arms a
                // candidate; without it the test would pass on any code.
                resume: true,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Resume),
                pty_size: (24, 80),
                scrollback_lines: 1000,
                kind: AgentLaunchKind::Reconnect {
                    status_message: crate::status_text::StatusText::default(),
                },
                wants_fullscreen: false,
                status_quiet: QuietSurfaces::LOUD,
            },
            client: latecomer,
        };
        let _ = engine.process_agent_launch_ready(data);

        assert!(
            !engine
                .resume_fallback_candidates
                .contains_key(tab.as_ref_id()),
            "a launch that never joined the tab must not arm a resume retry for it"
        );
        assert!(
            !engine.launched_drop_paste.contains_key(tab.as_ref_id()),
            "the drop-paste form describes the launched process, which is gone"
        );

        // The sweep is the thing that would have done the killing: with no
        // candidate armed it has nothing to act on, so the survivor stays.
        engine.sweep_resume_fallbacks((24, 80));
        assert_eq!(
            engine
                .providers
                .get(tab.as_ref_id())
                .and_then(crate::pty::PtyClient::child_process_id),
            running_pid,
            "the healthy child that was already in the tab must still be running"
        );
    }

    #[test]
    fn process_agent_launch_failed_create_clears_in_flight_and_returns_message() {
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        engine.mark_in_flight(InFlightKey::CreateAgent);
        let data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::Create {
                birth_identity: None,
                status_message: crate::status_text::StatusText::default(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: String::from("/tmp/wt"),
                owns_worktree: true,
                startup_result: None,
                status_op_id: String::new(),
            },
            "boom",
        );
        let (outcome, _create_final) = engine.process_agent_launch_failed(data);
        assert!(!engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot"))));
        assert!(!engine.is_in_flight(&InFlightKey::CreateAgent));
        assert!(
            matches!(outcome, AgentLaunchFailedOutcome::Create { message, .. } if message == "boom")
        );
    }

    #[test]
    fn a_failed_launch_of_a_command_that_is_not_claude_leaves_its_agent_stopped() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "project-1", "feat/x");
        session.provider = ProviderKind::new("my-tool");
        session.status = SessionStatus::Active;
        let _ = engine.session_store.upsert_session(&session);
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        let mut data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
            "my-tool: command not found",
        );
        data.request.provider = ProviderKind::new("my-tool");
        data.request.session.provider = ProviderKind::new("my-tool");
        let _ = engine.process_agent_launch_failed(data);
        assert_eq!(engine.sessions[0].status, SessionStatus::Detached);
    }

    #[test]
    fn process_agent_launch_failed_resume_fallback_marks_detached() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "project-1", "feat/x");
        let _ = engine.session_store.upsert_session(&session);
        engine.sessions.push(session);
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        // A client following the tab's start waits on its launch report.
        engine.operations.open(
            "op-start",
            crate::operations::OperationKind::TabStart,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        engine.operations.await_key(
            "op-start",
            &crate::operations::launch_binding_key("s1-slot"),
        );

        let data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::ResumeFallback {
                status_message: crate::status_text::StatusText::default(),
            },
            "boom",
        );
        let (outcome, _create_final) = engine.process_agent_launch_failed(data);
        assert!(matches!(outcome, AgentLaunchFailedOutcome::ResumeFallback));
        assert!(!engine.is_in_flight(&InFlightKey::AgentLaunch(TabId::new("s1-slot"))));
        assert_eq!(engine.sessions[0].status, SessionStatus::Detached);
        // The fresh start after a failed resume did not come up either: the
        // client is told so, with the reason, rather than left waiting.
        let record = engine
            .operations
            .view("op-start", std::time::Instant::now())
            .unwrap();
        assert_eq!(record.state, crate::operations::OperationState::Failed);
        assert!(record.message.contains("boom"), "{}", record.message);
    }

    /// A launch that never came up records the tab's last run as failed, which
    /// is what stops the web from starting that tab again on the next selection.
    #[test]
    fn process_agent_launch_failed_records_the_tabs_run_as_failed() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "project-1", "feat/x");
        let _ = engine.session_store.upsert_session(&session);
        engine.sessions.push(session);

        let data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
            "boom",
        );
        let _ = engine.process_agent_launch_failed(data);
        assert!(
            engine.tab_last_run_failed("s1-slot"),
            "a failed launch is the tab's last run ending badly"
        );
        let verdict = engine
            .tab_run_verdict("s1-slot")
            .expect("the verdict rides with the flag");
        assert_eq!(
            verdict.ending,
            crate::tab_verdict::TabRunEnding::LaunchFailed {
                error: "boom".to_string()
            },
            "the spawn error IS the diagnosis for a launch that never came up"
        );
        assert!(
            verdict.excerpt.is_empty(),
            "nothing ran, so there is no screen to excerpt"
        );
    }

    /// A create that failed has no agent behind it: recording a verdict for a tab
    /// nothing can ever ask about again would be a leak, one entry per failed
    /// create on a long-running server.
    #[test]
    fn process_agent_launch_failed_records_nothing_for_a_tab_that_no_longer_exists() {
        let (mut engine, _tmp) = test_engine();
        let data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::Create {
                birth_identity: None,
                status_message: crate::status_text::StatusText::default(),
                status_warns: false,
                status_notes: None,
                pull_request_pin: None,
                repo_path: String::from("/tmp/wt"),
                owns_worktree: true,
                startup_result: None,
                status_op_id: String::new(),
            },
            "boom",
        );
        let _ = engine.process_agent_launch_failed(data);
        assert!(engine.failed_tab_runs.is_empty());
    }

    #[test]
    fn process_agent_launch_failed_reconnect_returns_branch_name() {
        // Verifies that the Reconnect arm carries branch_name to the App for
        // the "Reconnect failed for agent \"…\": …" status format.
        let (mut engine, _tmp) = test_engine();
        let data = make_failed_data(
            "s1",
            "feat/x",
            AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
            "boom",
        );
        let (outcome, _create_final) = engine.process_agent_launch_failed(data);
        assert!(matches!(
            outcome,
            AgentLaunchFailedOutcome::Reconnect { session_id, agent_label, message }
                if session_id == "s1" && agent_label == "s1-title" && message == "boom"
        ));
    }

    #[test]
    fn process_agent_launch_failed_startup_auto_reopen_returns_branch_and_message() {
        let (mut engine, _tmp) = test_engine();
        let data = make_failed_data("s1", "feat/x", AgentLaunchKind::StartupAutoReopen, "boom");
        let (outcome, _create_final) = engine.process_agent_launch_failed(data);
        assert!(matches!(
            outcome,
            AgentLaunchFailedOutcome::StartupAutoReopen { session_id, agent_label, message }
                if session_id == "s1" && agent_label == "s1-title" && message == "boom"
        ));
    }

    /// Whether a failed tab launch was a brand-new tab or a reopened one.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum TabLaunch {
        NewTab,
        Reopened,
    }

    /// Build failed-launch data for an extra tab: `tab_id` differs from the
    /// session id, mirroring a real extra-tab launch.
    fn make_tab_failed_data(
        session_id: &str,
        tab_id: &str,
        branch: &str,
        launch: TabLaunch,
        message: &str,
    ) -> AgentLaunchFailedData {
        let is_fresh = launch == TabLaunch::NewTab;
        let session = sample_session(session_id, "project-1", branch);
        AgentLaunchFailedData {
            request: AgentLaunchRequest {
                tab_id: TabId::new(tab_id),
                provider: session.provider.clone(),
                replaced_missing_provider: None,
                session,
                provider_config: ProviderCommandConfig::default(),
                env: Vec::new(),
                project_env: None,
                identity: crate::term_identity::TerminalIdentity::default(),
                agent_environment: crate::agent_environment::AgentEnvironment::default(),
                resume: false,
                plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
                pty_size: (24, 80),
                scrollback_lines: 1000,
                kind: AgentLaunchKind::Tab {
                    is_fresh,
                    status_message: crate::status_text::StatusText::default(),
                },
                wants_fullscreen: false,
                status_quiet: QuietSurfaces::LOUD,
            },
            message: message.to_string().into(),
        }
    }

    #[test]
    fn process_agent_launch_failed_tab_returns_message_when_row_still_exists() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "project-1", "feat/x"));
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let data = make_tab_failed_data("s1", "tab-1", "feat/x", TabLaunch::NewTab, "boom");
        let (outcome, _) = engine.process_agent_launch_failed(data);

        assert!(matches!(
            outcome,
            AgentLaunchFailedOutcome::Tab { tab_id, agent_label, message, .. }
                if tab_id == "tab-1" && agent_label == "s1-title" && message == "boom"
        ));
        // A brand-new tab's very first spawn failure (`is_fresh: true`)
        // must delete the row so it doesn't linger as a permanently-broken
        // dormant tab, both in memory and in SQLite.
        assert!(
            !engine.agent_tabs.contains_key(TabIdRef::new("tab-1")),
            "a fresh tab's row must be deleted in memory on first-launch failure"
        );
        assert!(
            engine
                .session_store
                .load_agent_tabs()
                .expect("load tabs")
                .iter()
                .all(|t| t.id != "tab-1"),
            "a fresh tab's row must be deleted in SQLite on first-launch failure"
        );
    }

    #[test]
    fn process_agent_launch_failed_tab_keeps_row_when_not_fresh() {
        // The counterpart to the fresh-delete case above. An explicit
        // relaunch of an already-persisted dormant tab (`is_fresh: false`) must
        // KEEP its row on failure so the user can retry, surfacing the real
        // error instead of silently losing the tab.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "project-1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = crate::model::AgentTab {
            id: "tab-1".to_string(),
            session_id: "s1".to_string(),
            provider: crate::model::ProviderKind::new("codex"),
            sort_order: 1,
            created_at: chrono::Utc::now(),
        };
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);

        let data = make_tab_failed_data("s1", "tab-1", "feat/x", TabLaunch::Reopened, "boom");
        let (outcome, _) = engine.process_agent_launch_failed(data);

        assert!(matches!(
            outcome,
            AgentLaunchFailedOutcome::Tab { tab_id, agent_label, message, .. }
                if tab_id == "tab-1" && agent_label == "s1-title" && message == "boom"
        ));
        assert!(
            engine.agent_tabs.contains_key(TabIdRef::new("tab-1")),
            "a not-fresh (explicit relaunch) tab's row must survive a failure so the user can retry"
        );
        assert!(
            engine
                .session_store
                .load_agent_tabs()
                .expect("load tabs")
                .iter()
                .any(|t| t.id == "tab-1"),
            "the row must also survive in SQLite"
        );
    }

    #[test]
    fn process_agent_launch_failed_tab_is_silent_for_a_ghost_tab() {
        // An extra tab closed by the user while its launch was in flight has no
        // row left: a failure here is silent, not a warning, and must not delete
        // the already-gone row again.
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(sample_session("s1", "project-1", "feat/x"));

        // A client following the tab's create waits on its launch report.
        engine.operations.open(
            "op-tab",
            crate::operations::OperationKind::TabCreate,
            crate::operations::OperationPolicy {
                unknown_after: std::time::Duration::from_secs(60),
                retention: std::time::Duration::from_secs(60),
            },
            std::time::Instant::now(),
        );
        engine
            .operations
            .await_key("op-tab", &crate::operations::launch_binding_key("tab-1"));

        let data = make_tab_failed_data("s1", "tab-1", "feat/x", TabLaunch::NewTab, "boom");
        let (outcome, create_final) = engine.process_agent_launch_failed(data);

        assert!(matches!(outcome, AgentLaunchFailedOutcome::Silent));
        assert!(create_final.is_none());
        // Silent to the screen, but the client is told the launch did not
        // come up rather than left waiting forever.
        assert_eq!(
            engine
                .operations
                .view("op-tab", std::time::Instant::now())
                .unwrap()
                .state,
            crate::operations::OperationState::Failed
        );
    }

    #[test]
    fn detach_conflicting_worktree_session_returns_none_with_no_conflict() {
        let (mut engine, _tmp) = test_engine();
        let s1 = sample_session("s1", "project-1", "feat/x");
        engine.sessions.push(s1.clone());
        let detached = engine.detach_conflicting_worktree_session(&s1);
        assert!(detached.is_none());
    }

    // ── process_project_persistence_completed ────────────────────────────

    /// A saved change of some variables changes only those in memory, so one
    /// saved before it by another client is still there, and the view names
    /// only what this save changed.
    #[test]
    fn a_saved_env_change_changes_only_the_variables_it_names_in_memory() {
        let (mut engine, _tmp) = test_engine();
        let mut project = sample_project("p1", "/tmp/p1");
        project.env = BTreeMap::from([
            ("A".to_string(), "1".to_string()),
            ("B".to_string(), "2".to_string()),
        ]);
        engine.projects.push(project);
        let change = |changes: &[(&str, Option<&str>)]| ProjectPersistenceAction::ChangeEnv {
            project_id: "p1".to_string(),
            project_name: "p1-name".to_string(),
            changes: changes
                .iter()
                .map(|(name, value)| ((*name).to_string(), value.map(str::to_string)))
                .collect(),
        };

        engine.process_project_persistence_completed(change(&[("X", Some("shell"))]), Ok(()), None);
        let outcome = engine.process_project_persistence_completed(
            change(&[("A", None), ("B", Some("3"))]),
            Ok(()),
            None,
        );

        assert_eq!(
            engine.projects[0].env,
            BTreeMap::from([
                ("B".to_string(), "3".to_string()),
                ("X".to_string(), "shell".to_string()),
            ])
        );
        let ProjectPersistenceView::EnvUpdated { changes, .. } = outcome.view else {
            panic!("{:?}", outcome.view);
        };
        assert_eq!(
            changes,
            BTreeMap::from([
                ("A".to_string(), None),
                ("B".to_string(), Some("3".to_string()))
            ])
        );
    }

    #[test]
    fn process_project_persistence_completed_add_pushes_project_and_returns_added() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        let action = ProjectPersistenceAction::Add {
            project: Box::new(project.clone()),
            status_message: "Added project \"p1\" to workspace.".to_string().into(),
        };
        let outcome = engine.process_project_persistence_completed(action, Ok(()), None);
        assert_eq!(engine.projects.len(), 1);
        assert_eq!(engine.projects[0].id, "p1");
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::Added { ref project_id, ref status_message }
                if project_id == "p1" && status_message == "Added project \"p1\" to workspace."
        ));
    }

    #[test]
    fn process_project_persistence_completed_remove_drops_project_and_returns_removed() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let action = ProjectPersistenceAction::Remove {
            project_id: "p1".to_string(),
            project_name: "Pee One".to_string(),
        };
        let outcome = engine.process_project_persistence_completed(action, Ok(()), None);
        assert_eq!(engine.projects, []);
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::Removed { ref project_name } if project_name == "Pee One"
        ));
    }

    #[test]
    fn process_project_persistence_completed_remove_closes_project_terminals() {
        // The TUI's remove-project path lands here (not in Command::RemoveProject),
        // so the orphan cascade must live in this arm too: deleting it would keep
        // the rest of the suite green while re-introducing the unkillable
        // orphaned project terminal.
        let (mut engine, _tmp) = test_engine();
        let repo1 = tempfile::tempdir().expect("p1 dir");
        let repo2 = tempfile::tempdir().expect("p2 dir");
        engine.projects.push(sample_project(
            "p1",
            repo1.path().to_string_lossy().as_ref(),
        ));
        engine.projects.push(sample_project(
            "p2",
            repo2.path().to_string_lossy().as_ref(),
        ));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (t1, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("terminal on p1");
        let (t2, _) = engine
            .create_project_terminal("p2", 24, 80)
            .expect("terminal on p2");

        let action = ProjectPersistenceAction::Remove {
            project_id: "p1".to_string(),
            project_name: "Pee One".to_string(),
        };
        engine.process_project_persistence_completed(action, Ok(()), None);

        assert!(
            !engine.companion_terminals.contains_key(&t1),
            "removing a project must close its project terminals"
        );
        assert!(
            engine.terminating_ptys.iter().any(|t| t.id == t1),
            "the closed terminal is reaped gracefully via the terminating set"
        );
        assert!(
            engine.companion_terminals.contains_key(&t2),
            "another project's terminal must be untouched"
        );
    }

    #[test]
    fn process_project_persistence_completed_delete_closes_project_terminals() {
        // The TUI's delete-project path drives the ::Delete arm; same cascade,
        // same orphan risk.
        let (mut engine, _tmp) = test_engine();
        let repo1 = tempfile::tempdir().expect("p1 dir");
        let repo2 = tempfile::tempdir().expect("p2 dir");
        engine.projects.push(sample_project(
            "p1",
            repo1.path().to_string_lossy().as_ref(),
        ));
        engine.projects.push(sample_project(
            "p2",
            repo2.path().to_string_lossy().as_ref(),
        ));
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (t1, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("terminal on p1");
        let (t2, _) = engine
            .create_project_terminal("p2", 24, 80)
            .expect("terminal on p2");

        let action = ProjectPersistenceAction::Delete {
            project_id: "p1".to_string(),
            project_name: "Pee One".to_string(),
        };
        engine.process_project_persistence_completed(action, Ok(()), None);

        // Pin the surviving project by name: "p1 is absent" alone is also true
        // of a delete that wiped every project.
        assert_eq!(
            engine
                .projects
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            vec!["p2"],
            "only the deleted project is gone",
        );
        assert!(
            !engine.companion_terminals.contains_key(&t1),
            "deleting a project must close its project terminals"
        );
        assert!(
            engine.terminating_ptys.iter().any(|t| t.id == t1),
            "the closed terminal is reaped gracefully via the terminating set"
        );
        assert!(
            engine.companion_terminals.contains_key(&t2),
            "another project's terminal must be untouched"
        );
    }

    #[test]
    fn process_project_persistence_completed_update_default_provider_mutates_project() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let action = ProjectPersistenceAction::UpdateDefaultProvider {
            project_id: "p1".to_string(),
            project_name: "Pee One".to_string(),
            provider: Some(ProviderKind::from_str("claude")),
            global_default: ProviderKind::from_str("codex"),
        };
        let outcome = engine.process_project_persistence_completed(action, Ok(()), None);
        assert_eq!(
            engine.projects[0]
                .explicit_default_provider
                .as_ref()
                .map(crate::model::ProviderKind::as_str),
            Some("claude"),
        );
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::DefaultProviderUpdated { ref project_name, .. }
                if project_name == "Pee One"
        ));
    }

    #[test]
    fn process_project_persistence_completed_err_returns_persistence_failed() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let action = ProjectPersistenceAction::Remove {
            project_id: "p1".to_string(),
            project_name: "Pee One".to_string(),
        };
        let outcome = engine.process_project_persistence_completed(
            action,
            Err("disk full".to_string()),
            None,
        );
        assert_eq!(engine.projects.len(), 1);
        assert!(matches!(
            outcome.view,
            ProjectPersistenceView::PersistenceFailed { ref error } if error == "disk full"
        ));
    }

    // ── Engine::begin_delete_session ────────────────────────────────────────

    #[test]
    fn begin_delete_session_already_in_flight_returns_already_in_flight() {
        let (mut engine, _tmp) = test_engine();
        engine.pending_deletions.insert("s1".to_string());
        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AlreadyInFlight
        ));
    }

    #[test]
    fn begin_delete_session_unknown_id_returns_not_found() {
        let (mut engine, _tmp) = test_engine();
        let outcome =
            engine.begin_delete_session("missing", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(outcome, BeginDeleteSessionOutcome::NotFound));
    }

    #[test]
    fn begin_delete_session_refuses_while_a_tab_is_launching() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = sample_tab("tab-1", "s1", "codex", 1);
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new(tab.id.clone()), tab);
        // An extra tab whose launch is in flight is marked in-flight but not yet
        // in `providers`, so it is invisible to the live-tab check. Deleting must
        // refuse rather than race the worktree removal against the spawn.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("tab-1")));
        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(outcome, BeginDeleteSessionOutcome::TabLaunching));
    }

    #[test]
    fn begin_delete_session_refuses_to_remove_a_standalone_directory() {
        let (mut engine, _tmp) = test_engine();
        let session = crate::engine::test_support::sample_standalone_session(
            "standalone",
            "/tmp/existing-folder",
        );
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome = engine.begin_delete_session(
            "standalone",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        );

        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::Refused { ref message }
                if message.contains("dux never removes it")
                    && message.contains("existing-folder")
        ));
        assert!(!engine.pending_deletions.contains("standalone"));
        assert!(!engine.closing_sessions.contains("standalone"));
        assert!(
            engine
                .sessions
                .iter()
                .any(|session| session.id == "standalone")
        );
    }

    #[test]
    fn begin_delete_session_keeps_standalone_record_deletion_inline() {
        let (mut engine, _tmp) = test_engine();
        let session = crate::engine::test_support::sample_standalone_session(
            "standalone",
            "/tmp/existing-folder",
        );
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome =
            engine.begin_delete_session("standalone", crate::engine::WorktreeOnDelete::Keep, None);

        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::Inline {
                removal: WorktreeRemoval::NothingToRemove { ref folder_label, folder: crate::engine::FolderFate::KeptChosen }
            } if folder_label.ends_with("existing-folder")
        ));
        assert!(!engine.pending_deletions.contains("standalone"));
        assert!(!engine.closing_sessions.contains("standalone"));
    }

    #[test]
    fn begin_delete_session_inline_when_no_worktree_removal_needed() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        // delete_worktree=false → no git work needed → inline path
        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Keep, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::Inline {
                removal: WorktreeRemoval::PreservedOrphan
            }
        ));
        assert!(!engine.pending_deletions.contains("s1"));
    }

    #[test]
    fn begin_delete_orphan_session_returns_inline_not_not_found() {
        // A session whose project record is gone (orphan): no projects.push.
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "ghost", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        // Even requesting worktree removal, a missing project takes the inline
        // path (we cannot run git worktree remove without the repo), NOT NotFound,
        // which would silently no-op the user's delete.
        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(outcome, BeginDeleteSessionOutcome::Inline { .. }));
    }

    #[test]
    fn remove_project_command_cascades_sessions_keeping_worktrees() {
        let (mut engine, _tmp) = test_engine();
        // Two projects so the removal must keep the OTHER one untouched, and both
        // exist as real store rows so we can prove the project row itself is gone.
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.projects.push(sample_project("p2", "/tmp/p2"));
        engine
            .session_store
            .upsert_project(&crate::engine::project_to_project_config(
                &engine.projects[0],
            ))
            .unwrap();
        engine
            .session_store
            .upsert_project(&crate::engine::project_to_project_config(
                &engine.projects[1],
            ))
            .unwrap();
        let s1 = sample_session("s1", "p1", "feat/a");
        let s2 = sample_session("s2", "p1", "feat/b");
        let s3 = sample_session("s3", "p2", "feat/c");
        for s in [&s1, &s2, &s3] {
            engine.session_store.upsert_session(s).unwrap();
        }
        engine.sessions.push(s1);
        engine.sessions.push(s2);
        engine.sessions.push(s3);
        // A PR row on a doomed session proves the cascade clears session_prs too
        // (the FK cascade is unenforced, so the engine path must do it explicitly).
        engine.session_store.seed_pr_for_tests(
            &crate::storage::StoredPr {
                session_id: "s1".to_string(),
                pr_number: 7,
                host: "github.com".to_string(),
                owner_repo: "o/r".to_string(),
                state: "OPEN".to_string(),
                title: "t".to_string(),
                url: "u".to_string(),
            },
            crate::storage::SeededPr::Found,
        );

        let reaction = engine
            .apply(crate::engine::Command::RemoveProject {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
            })
            .expect("remove project");

        // Only p1 and its sessions are gone, from memory AND the store records,
        // synchronously and atomically (sessions, PR rows, and the project row).
        let session_ids: Vec<String> = engine.sessions.iter().map(|s| s.id.clone()).collect();
        assert_eq!(session_ids, vec!["s3".to_string()]);
        let project_ids: Vec<String> = engine.projects.iter().map(|p| p.id.clone()).collect();
        assert_eq!(project_ids, vec!["p2".to_string()]);
        let stored_sessions: Vec<String> = engine
            .session_store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(stored_sessions, vec!["s3".to_string()]);
        let stored_projects: Vec<String> = engine
            .session_store
            .load_projects()
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(stored_projects, vec!["p2".to_string()]);
        assert_eq!(
            engine.session_store.latest_found_prs_for_tests(),
            Vec::<crate::storage::StoredPr>::new()
        );
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        assert!(status.message.contains("Removed project \"p1-name\""));
    }

    #[test]
    fn remove_project_command_refuses_while_an_agent_deletion_is_pending() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let s1 = sample_session("s1", "p1", "feat/a");
        engine.session_store.upsert_session(&s1).unwrap();
        engine.sessions.push(s1);
        // One of the project's agents has an in-flight async worktree removal.
        engine.pending_deletions.insert("s1".to_string());

        let reaction = engine
            .apply(crate::engine::Command::RemoveProject {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
            })
            .expect("remove project");

        // The guard refuses with an error and mutates nothing: the session row,
        // the project, and the in-memory state all survive for a later retry.
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Error);
        assert_eq!(engine.sessions.len(), 1);
        assert_eq!(engine.projects.len(), 1);
        assert_eq!(engine.session_store.load_sessions().unwrap().len(), 1);
    }

    #[test]
    fn remove_ghost_project_command_clears_orphaned_sessions() {
        let (mut engine, _tmp) = test_engine();
        // Orphaned sessions: a project_id present on sessions with no project row.
        let s1 = sample_session("s1", "ghost", "feat/a");
        engine.session_store.upsert_session(&s1).unwrap();
        engine.sessions.push(s1);

        engine
            .apply(crate::engine::Command::RemoveProject {
                project_id: "ghost".to_string(),
                project_name: "ghost".to_string(),
            })
            .expect("remove ghost project");

        assert!(engine.sessions.is_empty());
        assert!(engine.session_store.load_sessions().unwrap().is_empty());
    }

    #[test]
    fn begin_delete_inline_preserved_orphan_when_no_delete_no_siblings() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Keep, None);
        match outcome {
            BeginDeleteSessionOutcome::Inline { removal } => {
                assert_eq!(removal, WorktreeRemoval::PreservedOrphan);
            }
            other => panic!("expected Inline, got {other:?}"),
        }
    }

    #[test]
    fn begin_delete_inline_preserved_shared_when_no_delete_with_sibling() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut a = sample_session("s1", "p1", "feat/x");
        let mut b = sample_session("s2", "p1", "feat/y");
        a.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/shared".to_string();
        b.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/shared".to_string();
        engine.session_store.upsert_session(&a).unwrap();
        engine.session_store.upsert_session(&b).unwrap();
        engine.sessions.push(a);
        engine.sessions.push(b);

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Keep, None);
        match outcome {
            BeginDeleteSessionOutcome::Inline { removal } => {
                assert_eq!(removal, WorktreeRemoval::PreservedShared);
            }
            other => panic!("expected Inline, got {other:?}"),
        }
    }

    #[test]
    fn begin_delete_inline_skipped_for_siblings_when_delete_with_sibling() {
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let mut a = sample_session("s1", "p1", "feat/x");
        let mut b = sample_session("s2", "p1", "feat/y");
        a.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/shared".to_string();
        b.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = "/tmp/shared".to_string();
        engine.session_store.upsert_session(&a).unwrap();
        engine.session_store.upsert_session(&b).unwrap();
        engine.sessions.push(a);
        engine.sessions.push(b);

        // delete_worktree=true but a sibling shares the worktree → skipped,
        // so this stays on the inline path (no git removal needed).
        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        match outcome {
            BeginDeleteSessionOutcome::Inline { removal } => {
                assert_eq!(removal, WorktreeRemoval::SkippedForSiblings);
            }
            other => panic!("expected Inline, got {other:?}"),
        }
    }

    #[test]
    fn a_delete_of_an_unknown_id_returns_none() {
        let (mut engine, _tmp) = test_engine();
        assert!(
            crate::engine::test_support::delete_through_pipeline(
                &mut engine,
                "missing",
                crate::engine::WorktreeOnDelete::Keep,
                None
            )
            .unwrap()
            .is_none()
        );
    }

    #[test]
    fn a_delete_is_refused_while_its_worktree_removal_is_already_running() {
        // The in-flight guard holds in release builds: a second delete of an
        // agent whose removal worker is already running is refused, leaving
        // the record and the worktree to the removal in progress.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.pending_deletions.insert("s1".to_string());

        let Err(refused) = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        ) else {
            panic!("a second delete is refused while the first is running");
        };
        assert!(
            refused.to_string().contains("already in progress"),
            "{refused}"
        );
        assert!(
            engine.sessions.iter().any(|s| s.id == "s1"),
            "session should be untouched when the in-flight guard fires",
        );
    }

    #[test]
    fn a_worktree_removing_delete_is_refused_while_a_tab_is_launching() {
        // A tab whose launch is in flight is marked in-flight but not yet in
        // `providers`, so nothing could stop it. A worktree-removing delete
        // refuses rather than race git against the spawning provider.
        let (mut engine, _tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let session = sample_session("s1", "p1", "feat/x");
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        // Mark the session-slot tab's launch in flight, under the id
        // `AgentSession::slot_tab_id` resolves to for this fixture.
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));

        let Err(refused) = crate::engine::test_support::delete_through_pipeline(
            &mut engine,
            "s1",
            crate::engine::WorktreeOnDelete::Remove,
            None,
        ) else {
            panic!("refused while a tab is launching");
        };
        assert!(refused.to_string().contains("still launching"), "{refused}");
        assert!(
            engine.sessions.iter().any(|s| s.id == "s1"),
            "session should be untouched when the tab-launch guard fires",
        );
    }

    // ── Engine::apply on the deletion family ─────────────────────────────

    #[test]
    fn apply_begin_delete_session_returns_already_in_flight_when_pending() {
        let (mut engine, _tmp) = test_engine();
        engine.pending_deletions.insert("s1".to_string());
        let reaction = engine
            .apply(crate::engine::Command::BeginDeleteSession {
                branches: None,
                delete_branch: None,
                session_id: "s1".to_string(),
                delete_worktree: true,
                delete_folder: None,
            })
            .unwrap();
        assert!(matches!(
            reaction,
            EventReaction::BeginDeleteSessionView(view)
                if matches!(view.outcome, BeginDeleteSessionOutcome::AlreadyInFlight)
        ));
    }

    #[test]
    fn apply_begin_delete_session_returns_not_found_for_unknown_id() {
        let (mut engine, _tmp) = test_engine();
        let reaction = engine
            .apply(crate::engine::Command::BeginDeleteSession {
                branches: None,
                delete_branch: None,
                session_id: "missing".to_string(),
                delete_worktree: false,
                delete_folder: None,
            })
            .unwrap();
        assert!(matches!(
            reaction,
            EventReaction::BeginDeleteSessionView(view)
                if matches!(view.outcome, BeginDeleteSessionOutcome::NotFound)
        ));
    }

    #[test]
    fn apply_finish_delete_session_returns_nothing_for_unknown_id() {
        let (mut engine, _tmp) = test_engine();
        let reaction = engine
            .apply(crate::engine::Command::FinishDeleteSession {
                session_id: "missing".to_string(),
                removal: crate::engine::WorktreeRemoval::PreservedOrphan,
                update_status: true,
            })
            .unwrap();
        assert!(matches!(reaction, EventReaction::Nothing));
    }

    #[test]
    fn apply_persist_project_add_writes_config_and_returns_outcome() {
        use crate::engine::events::ProjectPersistenceView;
        use crate::worker::ProjectPersistenceAction;
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        let action = ProjectPersistenceAction::Add {
            project: Box::new(project.clone()),
            status_message: "added".to_string().into(),
        };
        let reaction = engine
            .apply(crate::engine::Command::PersistProject {
                action: Box::new(action),
                status_op_id: None,
            })
            .expect("apply succeeds");
        assert!(
            matches!(
                reaction,
                EventReaction::ProjectPersistenceOutcome(ref o)
                if matches!(o.view, ProjectPersistenceView::Added { ref project_id, .. } if project_id == "p1")
            ),
            "expected Added outcome for p1"
        );
        assert!(engine.projects.iter().any(|p| p.id == "p1"));
        assert!(
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err(),
            "Add no longer dispatches a background worker"
        );
    }

    // ── Engine::apply on the agent-creation dispatch family ──────────────

    #[test]
    fn apply_dispatch_create_agent_request_returns_error_when_in_flight() {
        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::CreateAgent);
        let project = sample_project("p1", "/tmp/p1");
        let request = CreateAgentRequest::NewProject {
            project,
            custom_name: None,
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        };
        let reaction = engine
            .apply(crate::engine::Command::DispatchCreateAgentRequest {
                request: Box::new(request),
                busy_message: "busy".to_string().into(),
                term_size: (24, 80),
            })
            .expect("apply succeeds");
        assert!(matches!(
            reaction,
            EventReaction::Status(StatusUpdate {
                tone: StatusTone::Error,
                ..
            })
        ));
        assert!(engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    #[test]
    fn apply_dispatch_agent_launch_returns_already_launching_when_pending() {
        let (mut engine, _tmp) = test_engine();
        let session = sample_session("s1", "p1", "feat/x");
        engine.mark_in_flight(InFlightKey::AgentLaunch(TabId::new("s1-slot")));
        let request = AgentLaunchRequest {
            tab_id: session.slot_tab_id().to_owned(),
            provider: session.provider.clone(),
            replaced_missing_provider: None,
            session,
            provider_config: ProviderCommandConfig::default(),
            env: Vec::new(),
            project_env: None,
            identity: crate::term_identity::TerminalIdentity::default(),
            agent_environment: crate::agent_environment::AgentEnvironment::default(),
            resume: false,
            plan: crate::worker::LaunchPlan::as_today(crate::model::ConversationStart::Fresh),
            pty_size: (24, 80),
            scrollback_lines: 1000,
            kind: AgentLaunchKind::Reconnect {
                status_message: crate::status_text::StatusText::default(),
            },
            wants_fullscreen: false,
            status_quiet: QuietSurfaces::LOUD,
        };
        let reaction = engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("apply succeeds");
        let view = match reaction {
            EventReaction::DispatchAgentLaunchView(v) => *v,
            other => panic!(
                "expected DispatchAgentLaunchView, got {}",
                reaction_kind(&other)
            ),
        };
        assert!(!view.launched);
        assert!(view.status.is_some());
    }

    #[test]
    fn apply_pull_rejects_concurrent_pulls_for_same_repo() {
        let (mut engine, _tmp) = test_engine();
        let repo_path = PathBuf::from("/tmp/dummy-repo");
        engine.mark_in_flight(InFlightKey::Pull(repo_path.to_string_lossy().into_owned()));
        let reaction = engine
            .apply(crate::engine::Command::Pull {
                repo_path: repo_path.clone(),
                target: PullTarget::Session,
                busy_message: "busy".to_string().into(),
                already_running_message: "Pull already in progress".to_string().into(),
            })
            .expect("apply succeeds");
        assert!(matches!(
            reaction,
            EventReaction::Status(StatusUpdate {
                tone: StatusTone::Warning,
                ..
            })
        ));
    }

    // ── OpenPath, ToggleAgentAutoReopen, DeleteTerminal ──────────────────

    #[test]
    fn apply_toggle_agent_auto_reopen_updates_session_and_returns_status() {
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat/x");
        session.auto_reopen_enabled = false;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let reaction = engine
            .apply(crate::engine::Command::ToggleAgentAutoReopen {
                session_id: "s1".to_string(),
                branch_name: "feat/x".to_string(),
                new_enabled: true,
            })
            .expect("apply succeeds");
        assert!(engine.sessions[0].auto_reopen_enabled);
        assert!(matches!(
            reaction,
            EventReaction::Status(StatusUpdate {
                tone: StatusTone::Info,
                ..
            })
        ));
    }

    #[test]
    fn apply_toggle_agent_auto_reopen_keeps_in_memory_state_when_db_write_fails() {
        // DB-first invariant: if the upsert fails, the in-memory session
        // must still hold the prior auto_reopen_enabled value so the UI
        // and the database stay consistent. Otherwise the user sees the
        // toggle "succeed" visually but silently revert on next restart.
        let (mut engine, _tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat/x");
        session.auto_reopen_enabled = false;
        engine.session_store.upsert_session(&session).unwrap();
        let previous_updated_at = session.updated_at;
        engine.sessions.push(session);

        // Force the next upsert_session call to fail by dropping the
        // backing table out from under the engine.
        engine
            .session_store
            .break_sessions_table_for_test()
            .expect("break sessions table");

        let result = engine.apply(crate::engine::Command::ToggleAgentAutoReopen {
            session_id: "s1".to_string(),
            branch_name: "feat/x".to_string(),
            new_enabled: true,
        });

        assert!(result.is_err(), "expected toggle to surface the DB error");
        assert!(
            !engine.sessions[0].auto_reopen_enabled,
            "in-memory auto_reopen_enabled must not flip when the DB write fails",
        );
        assert_eq!(
            engine.sessions[0].updated_at, previous_updated_at,
            "updated_at must not advance when the DB write fails",
        );
    }

    #[test]
    fn apply_delete_terminal_returns_the_bare_view_when_terminal_missing() {
        let (mut engine, _tmp) = test_engine();
        // An open terminal's close is covered in `closing_tests`.
        let reaction = engine
            .apply(crate::engine::Command::DeleteTerminal {
                terminal_id: "missing".to_string(),
                force: false,
            })
            .expect("apply succeeds");
        let view = match reaction {
            EventReaction::DeleteTerminalView(v) => *v,
            other => panic!("expected DeleteTerminalView, got {}", reaction_kind(&other)),
        };
        assert_eq!(view.terminal_id, "missing");
    }

    // `Command::OpenPath` has no unit test here: its apply arm spawns a
    // detached thread that calls `crate::startup::open_path`, so even a test of
    // the synchronous status reaction opens the real handler and flakes CI.
    // The formatting is exercised by the App-level startup-command-log flow.

    // ── spawn_pr_check_for_session rate limit ───────────────────────────────

    #[test]
    fn spawn_pr_check_for_session_skips_when_recently_checked() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        // Pre-populate the rate-limit map with a fresh timestamp so the
        // 10-second guard short-circuits before any worker thread spawns.
        engine
            .pr_last_checked
            .insert("s1".to_string(), Instant::now());

        engine.spawn_pr_check_for_session("s1", crate::engine::PR_CHECK_MIN_INTERVAL);

        // No worker was spawned, so nothing should have been posted to the
        // channel. A short timeout keeps the test responsive while still
        // proving the rate-limit short-circuit fired.
        assert!(
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(50))
                .is_err(),
            "expected no worker event when rate-limit suppresses the check",
        );
    }

    #[test]
    fn spawn_pr_check_for_session_records_timestamp_before_spawning() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        assert!(!engine.pr_last_checked.contains_key("s1"));

        let before = Instant::now();
        engine.spawn_pr_check_for_session("s1", crate::engine::PR_CHECK_MIN_INTERVAL);

        // The timestamp must be recorded synchronously, before the worker
        // thread is spawned, so a burst of triggers within one tick cannot
        // all bypass the rate-limit. The exact Instant value isn't observable
        // across threads cleanly, so just verify an entry now exists and
        // that it is no older than the call site.
        let recorded = engine
            .pr_last_checked
            .get("s1")
            .copied()
            .expect("pr_last_checked entry should be recorded synchronously");
        assert!(
            recorded >= before,
            "recorded instant should be at or after the call site instant",
        );
        assert!(
            recorded.elapsed() < std::time::Duration::from_secs(1),
            "recorded instant should be very recent",
        );
    }

    #[test]
    fn foreground_pr_check_uses_tighter_window_than_background() {
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = GhStatus::Available;
        engine.sessions.push(sample_session("s1", "p1", "feat/x"));
        // Last checked 5s ago: inside the 10s background window, outside the 3s
        // foreground window.
        let five_ago = Instant::now()
            .checked_sub(std::time::Duration::from_secs(5))
            .unwrap();
        engine.pr_last_checked.insert("s1".to_string(), five_ago);

        // Background window (10s) → suppressed, timestamp unchanged.
        engine.spawn_pr_check_for_session("s1", crate::engine::PR_CHECK_MIN_INTERVAL);
        assert_eq!(engine.pr_last_checked.get("s1").copied(), Some(five_ago));

        // Foreground window (3s) → proceeds, timestamp refreshed.
        engine.spawn_foreground_pr_check("s1");
        assert!(engine.pr_last_checked.get("s1").copied().unwrap() > five_ago);
    }

    fn backoff_map() -> std::sync::Arc<std::sync::Mutex<crate::gh::BackoffSnapshot>> {
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()))
    }

    /// How one host's `gh` call ended.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum HostCall {
        HardFailed,
        Answered,
    }

    fn host_signal(host: &str, remaining: Option<i64>, call: HostCall) -> crate::gh::HostSignal {
        let hard_failed = call == HostCall::HardFailed;
        crate::gh::HostSignal {
            host: host.to_string(),
            rate: remaining.map(|remaining| crate::gh::RateLimitInfo {
                remaining,
                reset_at: Some(Utc::now() + chrono::Duration::seconds(120)),
                cost: Some(1),
            }),
            hard_failed,
            rate_limited: false,
        }
    }

    fn rate_limited_signal(host: &str) -> crate::gh::HostSignal {
        crate::gh::HostSignal {
            host: host.to_string(),
            rate: None,
            hard_failed: true,
            rate_limited: true,
        }
    }

    #[test]
    fn apply_pr_backoff_pauses_and_warns_when_low_per_host() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        Engine::apply_pr_backoff(
            &shared,
            &[host_signal("github.com", Some(5), HostCall::Answered)],
            &tx,
        );

        // The window is set for that host, ~120s out (the reset), not "now".
        let until = *shared
            .lock()
            .unwrap()
            .get("github.com")
            .expect("backoff set");
        let secs = until.saturating_duration_since(Instant::now()).as_secs();
        assert!((90..=130).contains(&secs), "backoff ~120s, got {secs}s");
        // Info-toned (self-dismissing), keyed per host, and worded as rate-limiting.
        match rx.try_recv() {
            Ok(WorkerEvent::CommandWorkerStarted(s)) => {
                assert!(s.key.is_some());
                assert_eq!(s.tone, crate::statusline::StatusTone::Info);
                assert!(s.message.contains("rate limit"), "got: {}", s.message);
            }
            _ => panic!("expected a keyed quota-low notice"),
        }
    }

    #[test]
    fn apply_pr_backoff_rate_limited_says_so_and_backs_off_longer() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        Engine::apply_pr_backoff(&shared, &[rate_limited_signal("github.com")], &tx);
        // A rate-limit hard failure pauses for the longer window, not the 60s one.
        let until = *shared
            .lock()
            .unwrap()
            .get("github.com")
            .expect("backoff set");
        let secs = until.saturating_duration_since(Instant::now()).as_secs();
        assert!(secs > 120, "rate-limit backoff should be long, got {secs}s");
        match rx.try_recv() {
            Ok(WorkerEvent::CommandWorkerStarted(s)) => {
                assert_eq!(s.tone, crate::statusline::StatusTone::Warning);
                assert!(
                    s.message.to_lowercase().contains("rate-limiting"),
                    "got: {}",
                    s.message,
                );
            }
            _ => panic!("expected a keyed rate-limit notice"),
        }
    }

    #[test]
    fn apply_pr_backoff_warns_only_once_while_active() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        let sig = [host_signal("github.com", Some(5), HostCall::Answered)];
        Engine::apply_pr_backoff(&shared, &sig, &tx);
        Engine::apply_pr_backoff(&shared, &sig, &tx);
        // First call warns; the second (window still active) must be silent.
        assert!(matches!(
            rx.try_recv(),
            Ok(WorkerEvent::CommandWorkerStarted(_))
        ));
        assert!(rx.try_recv().is_err(), "warning must fire only once");
    }

    #[test]
    fn apply_pr_backoff_hard_failure_not_masked_by_healthy_rate() {
        // A host with a HEALTHY rate reading AND hard_failed=true must still back
        // off.
        let (tx, _rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        Engine::apply_pr_backoff(
            &shared,
            &[host_signal("github.com", Some(5000), HostCall::HardFailed)],
            &tx,
        );
        assert!(
            shared.lock().unwrap().contains_key("github.com"),
            "a hard failure must pause even with a healthy quota reading",
        );
    }

    #[test]
    fn apply_pr_backoff_is_per_host() {
        // One bad host must not pause a healthy one.
        let (tx, _rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        Engine::apply_pr_backoff(
            &shared,
            &[
                host_signal("github.com", Some(5000), HostCall::Answered),
                host_signal("ghe.corp", None, HostCall::HardFailed),
            ],
            &tx,
        );
        let map = shared.lock().unwrap();
        assert!(!map.contains_key("github.com"), "healthy host not paused");
        assert!(map.contains_key("ghe.corp"), "failing host paused");
    }

    #[test]
    fn apply_pr_backoff_clears_backed_off_host_silently() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        shared.lock().unwrap().insert(
            "github.com".to_string(),
            Instant::now() + std::time::Duration::from_secs(120),
        );
        Engine::apply_pr_backoff(
            &shared,
            &[host_signal("github.com", Some(5000), HostCall::Answered)],
            &tx,
        );
        assert!(
            !shared.lock().unwrap().contains_key("github.com"),
            "healthy signal clears that host's backoff",
        );
        // No "resumed" toast: the Info-toned pause notice already auto-cleared, so a
        // fresh message on recovery would be stale.
        assert!(rx.try_recv().is_err(), "recovery must be silent");
    }

    #[test]
    fn apply_pr_backoff_healthy_from_idle_is_silent() {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = backoff_map();
        Engine::apply_pr_backoff(
            &shared,
            &[host_signal("github.com", Some(5000), HostCall::Answered)],
            &tx,
        );
        assert!(shared.lock().unwrap().is_empty());
        assert!(rx.try_recv().is_err(), "no message when never backed off");
    }

    #[test]
    fn pr_check_skips_while_its_host_is_backed_off_and_resumes_after() {
        // A future backoff window for the session's host makes the check a no-op
        // (via the in-flight/host skip inside the sync); an expired window lets it
        // proceed. Here we assert the shared-map contract the sync relies on.
        let shared = backoff_map();
        shared.lock().unwrap().insert(
            "github.com".to_string(),
            Instant::now() + std::time::Duration::from_secs(60),
        );
        let snap = shared.lock().unwrap().clone();
        assert!(
            snap.get("github.com").is_some_and(|u| Instant::now() < *u),
            "an active window must read as future",
        );
        // Expired window: no longer blocks.
        shared.lock().unwrap().insert(
            "github.com".to_string(),
            Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap(),
        );
        let snap = shared.lock().unwrap().clone();
        assert!(
            snap.get("github.com").is_none_or(|u| Instant::now() >= *u),
            "an expired window must not block",
        );
    }

    // ── Command::PersistGlobalEnv / ReloadConfig / RecoverConfig ────────────

    /// A recording `ConfigSurface` used by the dispatch tests below. It logs
    /// which method was called into a shared `Vec<String>` so the test can
    /// assert on dispatch, and posts `ConfigReloadReady` on reload.
    #[derive(Clone)]
    struct RecordingConfigSurface(Arc<Mutex<Vec<String>>>);

    impl crate::engine::ConfigSurface for RecordingConfigSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(
            &self,
            _paths: crate::config::DuxPaths,
            worker_tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
        ) {
            self.0.lock().unwrap().push("reload".into());
            crate::engine::ReloadCompletionGuard::new(worker_tx)
                .complete(Ok(crate::config::Config::default()));
        }

        fn recover_render(&self, _config: &crate::config::Config) -> String {
            self.0.lock().unwrap().push("recover_render".into());
            "# recovered\n".to_string()
        }
    }

    #[test]
    fn apply_persist_global_env_writes_through_queue() {
        let (mut engine, _tmp) = test_engine();
        let mut env = BTreeMap::new();
        env.insert("FOO".into(), "bar".into());
        let reaction = engine
            .apply(crate::engine::Command::PersistGlobalEnv { env })
            .expect("apply PersistGlobalEnv");
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        engine.config_writer.flush();
        assert!(
            std::fs::read_to_string(&engine.paths.config_path)
                .unwrap()
                .contains("FOO = \"bar\"")
        );
    }

    #[test]
    fn apply_reload_config_opens_barrier_and_invokes_surface() {
        let (mut engine, _tmp) = test_engine();
        let recorder = Arc::new(Mutex::new(Vec::new()));
        engine.surface = Box::new(RecordingConfigSurface(Arc::clone(&recorder)));

        let reaction = engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("apply ReloadConfig");
        assert!(matches!(reaction, EventReaction::Nothing));
        assert_eq!(*recorder.lock().unwrap(), vec!["reload".to_string()]);
        // The barrier is open until ConfigReloadReady lands.
        assert!(engine.reloading);
        assert!(engine.reload_guard.is_some());
    }

    /// A surface that reloads the real file on a worker thread, as the web
    /// surface does.
    struct FileReloadSurface;

    impl crate::engine::ConfigSurface for FileReloadSurface {
        fn start_surface(&self) -> crate::config::Surface {
            crate::config::Surface::DuxServer
        }

        fn reload(
            &self,
            paths: crate::config::DuxPaths,
            worker_tx: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
        ) {
            std::thread::spawn(move || {
                let guard = crate::engine::ReloadCompletionGuard::new(worker_tx);
                guard.complete(crate::config::load_config(&paths).map_err(|e| e.to_string()));
            });
        }

        fn recover_render(&self, config: &crate::config::Config) -> String {
            crate::config_write::render_config_plain(config)
        }
    }

    /// Two `dux config set` runs in quick succession each ask for a reload; the
    /// second arrives while the first is still reading and runs right after it.
    /// A client that asked during the first waits for the follow-up, not for
    /// the reload already reading.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one engine, each step asserting on the state the previous step left"
    )]
    fn a_reload_asked_for_during_a_reload_runs_right_after_it() {
        use crate::operations::{OperationKind, OperationState};
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        std::fs::write(&engine.paths.config_path, "[ui]\nleft_width_pct = 21\n").unwrap();
        let first = engine
            .apply_wire_operation(
                crate::wire::WireCommand::ReloadConfig {},
                OperationKind::ConfigReload,
            )
            .expect("first reload")
            .operation_id
            .expect("a record for the first");
        assert!(engine.reloading);
        std::fs::write(&engine.paths.config_path, "[ui]\nleft_width_pct = 22\n").unwrap();
        let second = engine
            .apply_wire_operation(
                crate::wire::WireCommand::ReloadConfig {},
                OperationKind::ConfigReload,
            )
            .expect("second reload");
        let status = second.status.expect("a status");
        assert!(status.message.contains("right after"), "{}", status.message);
        let second = second.operation_id.expect("a record for the second");
        let state_of = |engine: &Engine, id: &str| {
            engine
                .operations
                .peek(id, std::time::Instant::now())
                .expect("record kept")
                .state
        };
        assert_eq!(state_of(&engine, &first), OperationState::Running);
        assert_eq!(state_of(&engine, &second), OperationState::Running);
        // A third collapses into the same follow-up.
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("third reload");
        assert_eq!(
            engine
                .deferred_commands
                .iter()
                .filter(|c| matches!(c, crate::engine::Command::ReloadConfig))
                .count(),
            1
        );

        let mut reloads_finished = 0;
        while let Some(event) = try_recv_worker_event(&engine) {
            if !matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                continue;
            }
            reloads_finished += 1;
            let reaction = engine.process_worker_event(event);
            for reaction in flatten(reaction) {
                if let EventReaction::ApplyReloadedConfig(config) = reaction {
                    engine.apply_reloaded_config(*config).expect("apply");
                }
            }
            engine.finish_config_reload_operations(
                &crate::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() },
            );
            if reloads_finished == 1 {
                assert_eq!(state_of(&engine, &first), OperationState::Succeeded);
                assert_eq!(
                    state_of(&engine, &second),
                    OperationState::Running,
                    "the follow-up has not read the file yet"
                );
            }
            if !engine.reloading {
                break;
            }
        }
        assert_eq!(reloads_finished, 2, "the follow-up reload ran");
        assert_eq!(engine.config.ui.left_width_pct, 22);
        assert_eq!(state_of(&engine, &second), OperationState::Succeeded);

        // A follow-up whose own dispatch fails (the writer will not pause)
        // fails the clients waiting on it, and nothing later completes them.
        let running = engine
            .apply_wire_operation(
                crate::wire::WireCommand::ReloadConfig {},
                OperationKind::ConfigReload,
            )
            .expect("a reload")
            .operation_id
            .expect("record");
        let queued = engine
            .apply_wire_operation(
                crate::wire::WireCommand::ReloadConfig {},
                OperationKind::ConfigReload,
            )
            .expect("a queued reload")
            .operation_id
            .expect("record");
        let live_writer = std::mem::replace(
            &mut engine.config_writer,
            crate::config_queue::ConfigWriteQueue::with_dead_writer(),
        );
        while let Some(event) = try_recv_worker_event(&engine) {
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                engine.process_worker_event(event);
                break;
            }
        }
        engine.finish_config_reload_operations(
            &crate::config_reload_status::ConfigReloadOutcome::Applied { notes: Vec::new() },
        );
        assert_eq!(state_of(&engine, &running), OperationState::Succeeded);
        let failed = engine
            .operations
            .peek(&queued, std::time::Instant::now())
            .expect("kept");
        assert_eq!(failed.state, OperationState::Failed);
        assert_eq!(failed.message, "Config writer is busy; please retry.");
        assert!(!engine.reloading, "no reload is running");

        engine.config_writer = live_writer;
        let later = engine
            .apply_wire_operation(
                crate::wire::WireCommand::ReloadConfig {},
                OperationKind::ConfigReload,
            )
            .expect("a later reload")
            .operation_id
            .expect("record");
        loop {
            let event = try_recv_worker_event(&engine).expect("the later reload read the file");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                engine.process_worker_event(event);
                break;
            }
        }
        engine.finish_config_reload_operations(
            &crate::config_reload_status::ConfigReloadOutcome::Refused("no".to_string()),
        );
        assert_eq!(state_of(&engine, &later), OperationState::Failed);
        assert_eq!(
            engine
                .operations
                .peek(&queued, std::time::Instant::now())
                .unwrap()
                .message,
            "Config writer is busy; please retry.",
            "the later reload's outcome is not the failed follow-up's"
        );
    }

    /// A client that asked for a reload is told how it ended, in the words of
    /// the outcome its owner reports: applied (with what only a restart
    /// applies), adopted but not fully applied, or refused.
    #[test]
    fn a_reload_record_ends_on_the_outcome_its_owner_reports() {
        use crate::config_reload_status::ConfigReloadOutcome as Outcome;
        use crate::operations::{OperationKind, OperationState};
        let cases = [
            (
                Outcome::Applied { notes: Vec::new() },
                OperationState::Succeeded,
                "Configuration reloaded. New settings are active now.",
            ),
            (
                Outcome::Applied {
                    notes: vec!["Restart dux to use the new port.".to_string()],
                },
                OperationState::Succeeded,
                "Configuration reloaded. New settings are active now. Restart dux to use the \
                 new port.",
            ),
            (
                Outcome::ApplyFailed("the database is locked".to_string()),
                OperationState::Partial,
                "The reloaded config.toml is in force and its settings are active, but one step \
                 of applying it failed: the database is locked. Fix that, then reload the config \
                 again to finish.",
            ),
            (
                Outcome::Refused("config.toml no longer exists".to_string()),
                OperationState::Failed,
                "Config reload failed: config.toml no longer exists",
            ),
        ];
        for (outcome, state, message) in cases {
            let (mut engine, _tmp) = test_engine();
            engine.surface = Box::new(RecordingConfigSurface(Arc::new(Mutex::new(Vec::new()))));
            let id = engine
                .apply_wire_operation(
                    crate::wire::WireCommand::ReloadConfig {},
                    OperationKind::ConfigReload,
                )
                .expect("reload")
                .operation_id
                .expect("record");
            let event = try_recv_worker_event(&engine).expect("the reload finished");
            engine.process_worker_event(event);
            engine.finish_config_reload_operations(&outcome);
            let record = engine
                .operations
                .peek(&id, std::time::Instant::now())
                .expect("kept");
            assert_eq!(record.state, state, "{outcome:?}");
            assert_eq!(record.message, message);
        }
    }

    /// When a follow-up reload (or any deferred command) rides on a reload,
    /// the surfaces still see the transition from the config before it: the
    /// engine hands back the new config while its own is still the old one,
    /// so the Tailscale switch, the restart warning and the bind-change check
    /// all run.
    #[test]
    fn a_coalesced_reload_still_shows_the_surfaces_the_old_config() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        assert_eq!(engine.config.server.tailscale, "auto");
        std::fs::write(
            &engine.paths.config_path,
            "[server]\ntailscale = \"no\"\nport = 4999\n",
        )
        .unwrap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("first reload");
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("queued reload");
        let event = loop {
            let event = try_recv_worker_event(&engine).expect("the first reload finishes");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let applied = flatten(engine.process_worker_event(event))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::ApplyReloadedConfig(config) => Some(config),
                _ => None,
            })
            .expect("the surfaces get the reloaded config");
        assert_eq!(applied.server.tailscale, "no");
        assert_eq!(applied.server.port, 4999);
        assert_eq!(
            engine.config.server.tailscale, "auto",
            "the engine's own config is still the old one for the surfaces to compare"
        );
        assert_eq!(engine.config.server.port, Config::default().server.port);
    }

    /// Recovering over a file whose [server.auth] has no password while the
    /// running dux has one keeps the running password and says so, rather
    /// than writing "no password" as if the file had decided it.
    #[test]
    fn recovering_keeps_the_running_password_over_an_empty_one_and_says_so() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        let hash = crate::auth::hash_password(&crate::auth::Password::new(
            "the running password".to_string(),
        ))
        .expect("hash");
        engine.config.server.auth.password_hash = hash.clone();
        std::fs::write(
            &engine.paths.config_path,
            "[server.auth]\nrequire = \"tailnet\"\n",
        )
        .unwrap();
        let status = unwrap_status(
            engine
                .apply(crate::engine::Command::RecoverConfig)
                .expect("recover"),
        );
        let written = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        let auth = crate::config::auth_section_of(&written).expect("valid");
        assert_eq!(auth.password_hash, hash, "{written}");
        assert_eq!(
            auth.require,
            crate::config::AuthRequire::Tailnet,
            "the file's own setting"
        );
        assert_eq!(status.tone, StatusTone::Warning);
        assert!(
            status.message.contains("running password was kept"),
            "{}",
            status.message
        );
    }

    /// Make every later read of the session database fail, as a disk error
    /// would, through a second connection that drops a table.
    fn break_the_session_database(engine: &Engine) {
        let connection = rusqlite::Connection::open(&engine.paths.sessions_db_path).unwrap();
        connection.execute("DROP TABLE projects", []).unwrap();
    }

    /// A coalesced reload applies the new config to drain the deferred
    /// commands and then puts the old one back for the surface to apply:
    /// the GitHub integration's state goes back with it, so the surface's
    /// apply compares with the state from before the reload, and the `gh`
    /// probe a reload owes is asked for once, by that apply.
    #[test]
    fn a_coalesced_reload_hands_the_surface_the_github_state_from_before_it() {
        for was_enabled in [false, true] {
            let (mut engine, _tmp) = test_engine();
            engine.surface = Box::new(FileReloadSurface);
            engine.config.ui.github_integration = was_enabled;
            engine.github_integration_enabled = was_enabled;
            engine.gh_status = crate::model::GhStatus::Available;
            std::fs::write(
                &engine.paths.config_path,
                "[ui]\ngithub_integration = true\n",
            )
            .unwrap();
            engine
                .apply(crate::engine::Command::ReloadConfig)
                .expect("reload");
            let mut env = BTreeMap::new();
            env.insert("API".to_string(), "k".to_string());
            engine
                .apply(crate::engine::Command::PersistGlobalEnv { env })
                .expect("deferred");
            let event = loop {
                let event = try_recv_worker_event(&engine).expect("reload finishes");
                if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                    break event;
                }
            };
            let generation = engine.gh_probe.generation;
            let applied = flatten(engine.process_worker_event(event))
                .into_iter()
                .find_map(|reaction| match reaction {
                    EventReaction::ApplyReloadedConfig(config) => Some(config),
                    _ => None,
                })
                .expect("reloaded config");
            assert_eq!(
                engine.github_integration_enabled, was_enabled,
                "the surface reads the state from before the reload"
            );
            assert_eq!(
                engine.gh_probe.generation, generation,
                "the coalesced apply leaves the probe to the surface's apply"
            );
            engine.apply_reloaded_config(*applied).expect("apply");
            assert!(engine.github_integration_enabled);
            let probes = engine.gh_probe.generation.wrapping_sub(generation);
            assert_eq!(
                probes,
                u64::from(!was_enabled),
                "off to on asks gh once; on to on with a settled answer does not"
            );
        }
    }

    /// The engine's own apply of a coalesced reload failing still adopts the
    /// new config, so the surface is told it was adopted, with the config
    /// from before the reload to compare against, whether the GitHub
    /// integration was on before the apply, and what failed.
    #[test]
    fn an_engine_apply_failure_tells_the_surface_to_take_the_adopted_view() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        std::fs::write(&engine.paths.config_path, "[ui]\nleft_width_pct = 33\n").unwrap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("reload");
        let mut env = BTreeMap::new();
        env.insert("API".to_string(), "k".to_string());
        engine
            .apply(crate::engine::Command::PersistGlobalEnv { env })
            .expect("deferred");
        let event = loop {
            let event = try_recv_worker_event(&engine).expect("reload finishes");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        break_the_session_database(&engine);
        let was_enabled = engine.github_integration_enabled;
        let reactions = flatten(engine.process_worker_event(event));
        assert_eq!(engine.config.ui.left_width_pct, 33, "adopted");
        assert!(
            reactions.iter().any(|reaction| {
                matches!(reaction, EventReaction::ConfigAdopted { before, github_was_enabled, error }
                    if before.ui.left_width_pct != 33
                        && *github_was_enabled == was_enabled
                        && !error.is_empty())
            }),
            "{:?}",
            reactions.iter().map(reaction_kind).collect::<Vec<_>>()
        );
        // The config is in force, so this is not a refused reload: no
        // review-the-modal failure that would say the old settings still run.
        assert!(
            !reactions
                .iter()
                .any(|reaction| matches!(reaction, EventReaction::OpenConfigReloadFailedModal(_))),
            "{:?}",
            reactions.iter().map(reaction_kind).collect::<Vec<_>>()
        );
    }

    /// The surface's apply failing after a coalesced reload pre-swapped the
    /// config must not let the next save write the old config over the new
    /// file: memory stays as it was, so the writer's base goes back to match
    /// it, and the deferred change that was saved stays on disk.
    #[test]
    fn a_failed_apply_after_a_coalesced_reload_never_reverts_the_file() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        std::fs::write(
            &engine.paths.config_path,
            "[ui]\nleft_width_pct = 20\n\n[env]\nFOO = \"bar\"\n",
        )
        .unwrap();
        engine.config = crate::config::load_config(&engine.paths).unwrap();
        engine.retune_after_config_swap();
        // The reloaded file changes one setting and deletes another by hand.
        std::fs::write(
            &engine.paths.config_path,
            "[ui]\nleft_width_pct = 33\n\n[env]\n",
        )
        .unwrap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("reload");
        let mut env = BTreeMap::new();
        env.insert("API".to_string(), "k".to_string());
        engine
            .apply(crate::engine::Command::PersistGlobalEnv { env })
            .expect("deferred");
        let event = loop {
            let event = try_recv_worker_event(&engine).expect("reload finishes");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let applied = flatten(engine.process_worker_event(event))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::ApplyReloadedConfig(config) => Some(config),
                _ => None,
            })
            .expect("reloaded config");
        // An apply with no project list handed to it reads the database,
        // which is what fails here.
        engine.reloaded_projects = None;
        break_the_session_database(&engine);
        assert!(
            engine.apply_reloaded_config(*applied).is_err(),
            "the apply fails"
        );
        assert_eq!(
            engine.config.ui.left_width_pct, 33,
            "the engine keeps the new config anyway"
        );

        for round in 0..2 {
            let mut memory = engine.config.clone();
            memory.ui.copy_on_select = round == 0;
            engine.config_writer.save_eager(memory).expect("save");
        }
        let after = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            !after.contains("FOO"),
            "the deletion survives two saves:\n{after}"
        );
        assert!(
            after.contains("left_width_pct = 33"),
            "not reverted:\n{after}"
        );
        assert!(
            after.contains("API = \"k\""),
            "the deferred save stays:\n{after}"
        );
    }

    /// When a failed apply leaves the engine unable to derive its projects
    /// from the kept config, memory and the writer's base still agree, so
    /// the stale derived projects never count as a change memory made: a
    /// project the reloaded file added stays in the file across saves.
    #[test]
    fn a_failed_apply_never_lets_stale_projects_count_as_a_change() {
        let (mut engine, _tmp) = test_engine();
        std::fs::write(
            &engine.paths.config_path,
            "[[projects]]\nid = \"a\"\npath = \"/tmp/a\"\n",
        )
        .unwrap();
        engine.config = crate::config::load_config(&engine.paths).unwrap();
        engine.retune_after_config_swap();
        std::fs::write(
            &engine.paths.config_path,
            "[[projects]]\nid = \"a\"\npath = \"/tmp/a\"\n\n[[projects]]\nid = \"b\"\npath = \"/tmp/b\"\n",
        )
        .unwrap();
        let reloaded = crate::config::load_config(&engine.paths).unwrap();
        break_the_session_database(&engine);
        assert!(engine.apply_reloaded_config(reloaded).is_err());
        // The engine's projects could not be derived from the kept config, so
        // they are the old ones; persisting them is a save from memory.
        engine.persist_projects_to_config().expect("persist");
        for round in 0..2 {
            let mut memory = engine.config.clone();
            memory.ui.copy_on_select = round == 0;
            engine.config_writer.save_eager(memory).expect("save");
            let after = std::fs::read_to_string(&engine.paths.config_path).unwrap();
            assert!(
                after.contains("/tmp/a") && after.contains("/tmp/b"),
                "save {round}:\n{after}"
            );
        }
    }

    /// A deferred change saved during a reload is part of the file the
    /// surfaced config agrees with: a later `dux config set` of that same
    /// setting is not undone when a pending save is flushed.
    #[test]
    fn a_set_after_a_deferred_change_survives_the_next_flush() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        std::fs::write(&engine.paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        engine.config = crate::config::load_config(&engine.paths).unwrap();
        engine.retune_after_config_swap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("reload");
        let mut env = BTreeMap::new();
        env.insert("API".to_string(), "deferred".to_string());
        engine
            .apply(crate::engine::Command::PersistGlobalEnv { env })
            .expect("deferred");
        let event = loop {
            let event = try_recv_worker_event(&engine).expect("reload finishes");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        let applied = flatten(engine.process_worker_event(event))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::ApplyReloadedConfig(config) => Some(config),
                _ => None,
            })
            .expect("reloaded config");
        engine.apply_reloaded_config(*applied).expect("apply");

        let key = crate::config_keys::lookup("env.API").unwrap();
        crate::config_keys::set_secret_text(
            &engine.paths.config_path,
            &key,
            &crate::auth::Password::new("from-set".to_string()),
        )
        .unwrap();
        let mut memory = engine.config.clone();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        engine.config_writer.save_lazy(memory);
        drop(engine.config_writer.quiesce());
        let after = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            after.contains("API = \"from-set\""),
            "the set survives:\n{after}"
        );
    }

    #[test]
    fn rv_failed_apply_resurrects_project_deleted_by_hand() {
        let (mut engine, _tmp) = test_engine();
        std::fs::write(
            &engine.paths.config_path,
            "[[projects]]\nid = \"a\"\npath = \"/tmp/a\"\n\n[[projects]]\nid = \"c\"\npath = \"/tmp/c\"\n",
        )
        .unwrap();
        let loaded = crate::config::load_config(&engine.paths).unwrap();
        for (i, p) in loaded.projects.iter().enumerate() {
            engine
                .session_store
                .upsert_project_at(p, i64::try_from(i).expect("project index fits in i64"))
                .unwrap();
        }
        engine.apply_reloaded_config(loaded).expect("first apply");
        eprintln!(
            "engine projects: {:?}",
            engine
                .projects
                .iter()
                .map(|p| p.id.clone())
                .collect::<Vec<_>>()
        );
        std::fs::write(
            &engine.paths.config_path,
            "[[projects]]\nid = \"a\"\npath = \"/tmp/a\"\n",
        )
        .unwrap();
        let reloaded = crate::config::load_config(&engine.paths).unwrap();
        break_the_session_database(&engine);
        assert!(engine.apply_reloaded_config(reloaded).is_err());
        for round in 0..3 {
            let mut memory = engine.config.clone();
            memory.ui.copy_on_select = round % 2 == 0;
            engine.config_writer.save_eager(memory).expect("save");
            let after = std::fs::read_to_string(&engine.paths.config_path).unwrap();
            eprintln!(
                "ROUND {round}:\n{}",
                after.lines().take(12).collect::<Vec<_>>().join("\n")
            );
            let saved: toml::Table = toml::from_str(&after).expect("the saved config reads");
            let ids: Vec<&str> = saved
                .get("projects")
                .and_then(toml::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|project| project.get("id").and_then(toml::Value::as_str))
                .collect();
            assert_eq!(
                ids,
                ["a"],
                "save {round}: hand-deleted project came back\n{after}"
            );
        }
    }

    #[test]
    fn rv_set_between_reload_read_and_deferred_write_is_reverted() {
        let (mut engine, _tmp) = test_engine();
        engine.surface = Box::new(FileReloadSurface);
        std::fs::write(&engine.paths.config_path, "[ui]\nleft_width_pct = 20\n").unwrap();
        engine.config = crate::config::load_config(&engine.paths).unwrap();
        engine.retune_after_config_swap();
        engine
            .apply(crate::engine::Command::ReloadConfig)
            .expect("reload");
        let mut env = BTreeMap::new();
        env.insert("API".to_string(), "deferred".to_string());
        engine
            .apply(crate::engine::Command::PersistGlobalEnv { env })
            .expect("deferred");
        let event = loop {
            let event = try_recv_worker_event(&engine).expect("reload finishes");
            if matches!(event, WorkerEvent::ConfigReloadReady(_)) {
                break event;
            }
        };
        // `dux config set ui.left_width_pct 40` lands after the reload read the file.
        let key = crate::config_keys::lookup("ui.left_width_pct").unwrap();
        crate::config_keys::set_plain(&engine.paths.config_path, &key, "40").unwrap();
        let applied = flatten(engine.process_worker_event(event))
            .into_iter()
            .find_map(|reaction| match reaction {
                EventReaction::ApplyReloadedConfig(config) => Some(config),
                _ => None,
            })
            .expect("reloaded config");
        engine.apply_reloaded_config(*applied).expect("apply");
        let mid = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            mid.contains("left_width_pct = 40"),
            "after deferred:\n{mid}"
        );
        let mut memory = engine.config.clone();
        memory.ui.copy_on_select = !memory.ui.copy_on_select;
        engine.config_writer.save_lazy(memory);
        drop(engine.config_writer.quiesce());
        let after = std::fs::read_to_string(&engine.paths.config_path).unwrap();
        assert!(
            after.contains("left_width_pct = 40"),
            "the set was reverted:\n{}",
            after
                .lines()
                .filter(|l| l.contains("left_width") || l.contains("API"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    fn flatten(reaction: EventReaction) -> Vec<EventReaction> {
        match reaction {
            EventReaction::Multi(list) => list.into_iter().flat_map(flatten).collect(),
            other => vec![other],
        }
    }

    #[test]
    fn apply_recover_config_renders_via_surface_and_writes() {
        let (mut engine, _tmp) = test_engine();
        let recorder = Arc::new(Mutex::new(Vec::new()));
        engine.surface = Box::new(RecordingConfigSurface(Arc::clone(&recorder)));

        let reaction = engine
            .apply(crate::engine::Command::RecoverConfig)
            .expect("apply RecoverConfig");
        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        assert_eq!(
            *recorder.lock().unwrap(),
            vec!["recover_render".to_string()]
        );
        assert_eq!(
            std::fs::read_to_string(&engine.paths.config_path).unwrap(),
            "# recovered\n"
        );
    }

    // ── spawn_command_worker primitive ────────────────────────────────────

    /// Drain a single `WorkerEvent` from `engine.worker_rx`, polling with a
    /// bounded sleep so a slow CI runner still gets a chance to deliver the
    /// background thread's event. Returns `None` if the budget is exhausted.
    fn try_recv_worker_event(engine: &Engine) -> Option<WorkerEvent> {
        for _ in 0..200 {
            if let Ok(event) = engine.worker_rx.try_recv() {
                return Some(event);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn command_worker_already_in_flight_returns_status() {
        use crate::engine::CommandWorkerSpec;

        let (mut engine, _tmp) = test_engine();
        engine.mark_in_flight(InFlightKey::CreateAgent);
        let reaction = engine.spawn_command_worker(
            CommandWorkerSpec {
                label: "create-agent".into(),
                in_flight_key: Some(InFlightKey::CreateAgent),
                busy_status: Some(StatusUpdate::busy("starting")),
                already_running_status: Some(StatusUpdate::error("already")),
                panic_event: None,
            },
            |_tx| panic!("job must not run when already in flight"),
        );
        match reaction {
            EventReaction::Status(status) => assert_eq!(status.message, "already"),
            other => panic!("expected Status, got {}", reaction_kind(&other)),
        }
        // The pre-existing in-flight key must still be present: the
        // primitive's guard does not clear keys it did not insert.
        assert!(engine.is_in_flight(&InFlightKey::CreateAgent));
        // No worker event should arrive: the job was never spawned.
        assert!(engine.worker_rx.try_recv().is_err());
    }

    #[test]
    fn command_worker_busy_status_arrives_before_completion() {
        use crate::engine::CommandWorkerSpec;

        let (mut engine, _tmp) = test_engine();
        let reaction = engine.spawn_command_worker(
            CommandWorkerSpec {
                label: "fifo-test".into(),
                in_flight_key: None,
                busy_status: Some(StatusUpdate::busy("starting")),
                already_running_status: None,
                panic_event: None,
            },
            |tx| {
                // The job's only side-effect is delivering a second event,
                // which lets the test assert FIFO ordering against the busy
                // status the primitive enqueued synchronously.
                let _ = tx.send(WorkerEvent::CommandWorkerStarted(StatusUpdate::info(
                    "done",
                )));
            },
        );
        assert!(matches!(reaction, EventReaction::Nothing));

        let first = engine
            .worker_rx
            .try_recv()
            .expect("busy status must be enqueued synchronously before the worker thread starts");
        match first {
            WorkerEvent::CommandWorkerStarted(status) => {
                assert_eq!(status.message, "starting");
            }
            other => panic!(
                "expected CommandWorkerStarted(starting), got {other:?}",
                other = std::any::type_name_of_val(&other)
            ),
        }

        let second = try_recv_worker_event(&engine).expect("worker completion event missing");
        match second {
            WorkerEvent::CommandWorkerStarted(status) => {
                assert_eq!(status.message, "done");
            }
            other => panic!(
                "expected CommandWorkerStarted(done), got {other:?}",
                other = std::any::type_name_of_val(&other)
            ),
        }
    }

    #[test]
    fn command_worker_clears_in_flight_on_panic() {
        use crate::engine::CommandWorkerSpec;

        let (mut engine, _tmp) = test_engine();
        let reaction = engine.spawn_command_worker(
            CommandWorkerSpec {
                label: "panic-test".into(),
                in_flight_key: Some(InFlightKey::CreateAgent),
                busy_status: None,
                already_running_status: None,
                panic_event: Some(Box::new(|reason| WorkerEvent::CreateAgentFailed {
                    status_op_id: "op-test".to_string(),
                    attempted_name: None,
                    message: format!("panic: {reason}").into(),
                })),
            },
            |_tx| panic!("boom"),
        );
        assert!(matches!(reaction, EventReaction::Nothing));
        // The primitive marked the key synchronously; the worker is still
        // running, so the key is present until the synthesised failure
        // event is processed.
        assert!(engine.is_in_flight(&InFlightKey::CreateAgent));

        let event = try_recv_worker_event(&engine)
            .expect("synthesised CreateAgentFailed event must arrive after the panic");
        let message_contains_panic = matches!(&event, WorkerEvent::CreateAgentFailed { message: m, .. } if m.contains("boom"));
        assert!(
            message_contains_panic,
            "expected the synthesised failure event to carry the panic message",
        );

        // Routing through the normal completion-event handler is what
        // actually clears the in-flight key: the primitive does not
        // double-up on the cleanup path.
        let _ = engine.process_worker_event(event);
        assert!(!engine.is_in_flight(&InFlightKey::CreateAgent));
    }

    #[test]
    fn command_worker_no_busy_status_emits_no_started_event() {
        use crate::engine::CommandWorkerSpec;

        // Documents the silent-spawn path used by `spawn_resource_stats_worker`
        // and `Command::DispatchAgentLaunch`: when `busy_status` is `None`,
        // the primitive does not enqueue a `CommandWorkerStarted` event,
        // so the only thing on the channel is whatever the job itself sends.
        let (mut engine, _tmp) = test_engine();
        let reaction = engine.spawn_command_worker(
            CommandWorkerSpec {
                label: "silent".into(),
                in_flight_key: None,
                busy_status: None,
                already_running_status: None,
                panic_event: None,
            },
            |tx| {
                let _ = tx.send(WorkerEvent::ResourceStatsReady(Vec::new(), false));
            },
        );
        assert!(matches!(reaction, EventReaction::Nothing));

        let first = try_recv_worker_event(&engine).expect("job must produce a single event");
        assert!(
            matches!(first, WorkerEvent::ResourceStatsReady(ref rows, _) if rows.is_empty()),
            "expected ResourceStatsReady(empty), the silent-spawn path must not synthesise a CommandWorkerStarted event",
        );
        assert!(engine.worker_rx.try_recv().is_err());
    }

    // ── spawn_background_worker primitive ─────────────────────────────────

    #[test]
    fn background_worker_logs_panic_without_event_when_panic_event_none() {
        use crate::engine::BackgroundWorkerSpec;

        // Documents the log-only panic path used by background workers whose
        // completion event has no failure variant (e.g. the PR-refresh
        // workers and `spawn_project_branch_status_checks`). The worker
        // panics; the primitive must not synthesise an event onto the
        // worker channel.
        let (mut engine, _tmp) = test_engine();
        engine.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "panic-no-event".into(),
                in_flight_key: None,
                panic_event: None,
            },
            |_tx| panic!("boom"),
        );

        // Wait long enough for the spawned thread to run and panic. The
        // primitive's catch_unwind catches the unwinding and logs; with
        // `panic_event: None` nothing is sent on the channel.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "no worker event should arrive when panic_event is None",
        );
    }

    // ── Keyed status pairs ──────────────────────────────────────────────

    #[test]
    fn pull_completed_project_ok_carries_keyed_status() {
        let (mut engine, _tmp) = test_engine();
        let project = sample_project("p1", "/tmp/p1");
        engine.projects.push(project);
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: None,
            },
            result: Ok(crate::worker::PullOutcome::Pulled {
                current_branch: None,
                default_warning: None,
            }),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::info(
                    "Refreshed project \"p1-name\". Local branch is up to date with remote.",
                ),
            ),
        });

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Info);
        assert_eq!(
            status.key.as_deref(),
            Some("pull-project:p1"),
            "pull-project completion must carry the keyed correlation key"
        );
    }

    #[test]
    fn pull_completed_project_err_carries_keyed_status() {
        let (mut engine, _tmp) = test_engine();
        let repo_path = "/tmp/p1".to_string();
        engine.mark_in_flight(project_pull_key(&repo_path));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path,
            target: PullTarget::Project {
                project_id: "p1".to_string(),
                project_name: "p1-name".to_string(),
                leading_branch: None,
            },
            result: Err("network error".to_string()),
            status: crate::engine::ResolvedFinal::new(
                "pull-project:p1",
                crate::engine::Final::error(
                    "Project refresh failed for \"p1-name\": network error",
                ),
            ),
        });

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Error);
        assert_eq!(
            status.key.as_deref(),
            Some("pull-project:p1"),
            "pull-project failure must carry the same key as the busy"
        );
    }

    #[test]
    fn pull_completed_session_ok_carries_keyed_status() {
        let (mut engine, _tmp) = test_engine();
        let repo_path = "/tmp/wt-session".to_string();
        engine.mark_in_flight(InFlightKey::Pull(repo_path.clone()));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Session,
            result: Ok(crate::worker::PullOutcome::Pulled {
                current_branch: None,
                default_warning: None,
            }),
            status: crate::engine::ResolvedFinal::new(
                "pull-session:/tmp/wt-session",
                crate::engine::Final::info(
                    "Pulled latest changes from remote successfully. Local branch is up to date.",
                ),
            ),
        });

        // Session pull success returns Multi([Status, ReloadChangedFiles]).
        let status = match reaction {
            EventReaction::Multi(ref items) => items
                .iter()
                .find_map(|r| {
                    if let EventReaction::Status(s) = r {
                        Some(s.clone())
                    } else {
                        None
                    }
                })
                .expect("expected a Status inside Multi"),
            other => panic!("expected Multi, got {}", reaction_kind(&other)),
        };
        assert_eq!(status.tone, StatusTone::Info);
        assert_eq!(
            status.key.as_deref(),
            Some("pull-session:/tmp/wt-session"),
            "pull-session completion must carry the keyed correlation key"
        );
    }

    #[test]
    fn pull_completed_session_err_carries_keyed_status() {
        let (mut engine, _tmp) = test_engine();
        let repo_path = "/tmp/wt-session".to_string();
        engine.mark_in_flight(InFlightKey::Pull(repo_path.clone()));

        let reaction = engine.process_worker_event(WorkerEvent::PullCompleted {
            repo_path: repo_path.clone(),
            target: PullTarget::Session,
            result: Err("no remote".to_string()),
            status: crate::engine::ResolvedFinal::new(
                "pull-session:/tmp/wt-session",
                crate::engine::Final::error("Pull from remote failed: no remote"),
            ),
        });

        let status = unwrap_status(reaction);
        assert_eq!(status.tone, StatusTone::Error);
        assert_eq!(
            status.key.as_deref(),
            Some("pull-session:/tmp/wt-session"),
            "pull-session failure must carry the same key as the busy"
        );
    }

    #[test]
    fn status_update_with_key_builder_roundtrips() {
        let s = StatusUpdate::info("hello").with_key("my-key");
        assert_eq!(s.tone, StatusTone::Info);
        assert_eq!(s.message, "hello");
        assert_eq!(s.key.as_deref(), Some("my-key"));
    }

    #[test]
    fn status_update_keyed_constructor() {
        let s = StatusUpdate::keyed("op-key", StatusTone::Warning, "slow…");
        assert_eq!(s.tone, StatusTone::Warning);
        assert_eq!(s.message, "slow\u{2026}");
        assert_eq!(s.key.as_deref(), Some("op-key"));
    }

    #[test]
    fn status_update_helpers_default_to_no_key() {
        assert!(StatusUpdate::info("x").key.is_none());
        assert!(StatusUpdate::busy("x").key.is_none());
        assert!(StatusUpdate::warning("x").key.is_none());
        assert!(StatusUpdate::error("x").key.is_none());
    }

    #[test]
    fn loop_worker_continues_after_iteration_panic() {
        use crate::engine::{LoopControl, LoopWorkerSpec};
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Distinguishing the loop primitive from the one-shot ones: a panicking
        // iteration must not kill the watcher. The body panics twice, then
        // breaks, so iteration 2 running proves the panics were caught.
        let (engine, _tmp) = test_engine();
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_for_body = Arc::clone(&counter);
        engine.spawn_loop_worker(
            LoopWorkerSpec {
                label: "panic-loop-test".into(),
                feature: "nothing a user can see".into(),
                remedy: crate::poller_status::REMEDY_RESTART_DUX.into(),
            },
            move |_tx| {
                // Two panicking iterations, so the once-per-streak rule is what
                // the count below measures rather than there having been one
                // panic to report.
                let n = counter_for_body.fetch_add(1, Ordering::Relaxed);
                assert!(n >= 2, "this iteration panics");
                LoopControl::Break
            },
        );

        // Wait until the iteration after the panics has run.
        for _ in 0..200 {
            if counter.load(Ordering::Relaxed) >= 3 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            counter.load(Ordering::Relaxed) >= 3,
            "loop did not continue past panic; counter = {}",
            counter.load(Ordering::Relaxed),
        );

        // The recovery is also said out loud: a watcher that died and came back
        // is why a list stopped moving, and the log was the only place that
        // knew. Exactly one sentence, however many iterations panic.
        let posted = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("a restart status");
        let WorkerEvent::PollerStatus(status) = posted else {
            panic!("a caught panic reports on the poller-status lane");
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Warning);
        assert!(status.message.contains("nothing a user can see"));
        assert!(status.message.contains("dux.log"));
        assert!(
            engine.worker_rx.try_recv().is_err(),
            "the second panic of the same streak says nothing more"
        );
    }

    /// And the other half of the rule: a worker that ran cleanly for a streak
    /// and then fell over again is a different failure, so it is reported again
    /// rather than silenced for the life of the process.
    #[test]
    fn loop_worker_reports_a_panic_again_after_a_streak_of_clean_iterations() {
        use crate::engine::{LoopControl, LoopWorkerSpec};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (engine, _tmp) = test_engine();
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_for_body = Arc::clone(&counter);
        let clean = usize::try_from(crate::poller_status::REARM_AFTER_SUCCESSES)
            .expect("the re-arm count fits in usize");
        engine.spawn_loop_worker(
            LoopWorkerSpec {
                label: "rearm-loop-test".into(),
                feature: "nothing a user can see".into(),
                remedy: crate::poller_status::REMEDY_RESTART_DUX.into(),
            },
            move |_tx| {
                let n = counter_for_body.fetch_add(1, Ordering::Relaxed);
                assert!(!(n == 0 || n == clean + 1), "this iteration panics");
                if n > clean + 1 {
                    return LoopControl::Break;
                }
                LoopControl::Continue
            },
        );

        for _ in 0..2 {
            let posted = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("a restart status");
            let WorkerEvent::PollerStatus(status) = posted else {
                panic!("a caught panic reports on the poller-status lane");
            };
            assert_eq!(status.tone, crate::statusline::StatusTone::Warning);
        }
    }

    // ── Panic-safety: worktree-remove worker ─────────────────────────────

    #[test]
    fn the_deferred_removal_worker_honors_provenance_too() {
        // The async path (a live agent whose PTY must reap first) runs the
        // removal on a worker, so the gate has to travel with the request. The
        // synchronous and deferred paths must not disagree about whose branch
        // it is.
        let (mut engine, tmp) = test_engine();
        let repo = repo_with_branches(tmp.path(), &["develop"]);
        let worktree = attach_worktree(&repo, "develop");
        crate::test_git::record_dux_worktree(
            &engine.paths.sessions_db_path,
            "p1",
            &worktree,
            Some("develop"),
        );

        engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
            branches: crate::branch_history::BranchPlan {
                keep: vec![crate::branch_history::PlannedKeep {
                    role: crate::branch_history::BranchRole::Current,
                    name: "develop".to_string(),
                    because: crate::branch_history::KeptBecause::NotDuxs {
                        provenance: "attached".to_string(),
                    },
                    identity: None,
                    tip: None,
                }],
                ..Default::default()
            },
            session_id: "s1".to_string(),
            project_path: repo.to_string_lossy().to_string(),
            managed: crate::model::ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "develop".to_string(),
                initial_branch: "develop".to_string(),
                branch_provenance: crate::model::BranchProvenance::AttachedExisting,
                worktree_path: worktree.to_string_lossy().to_string(),
            },
            busy_message: "Removing worktree\u{2026}".to_string().into(),
            processes: crate::engine::RemovalProcesses::none(),
        });

        let event = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the worker must report back");
        match event {
            crate::worker::WorkerEvent::WorktreeRemoveCompleted { result, .. } => {
                assert_eq!(
                    result.unwrap(),
                    current_only("develop", not_duxs("attached"))
                );
            }
            _ => panic!("expected a WorktreeRemoveCompleted event"),
        }
        assert!(!worktree.exists(), "the worktree still goes");
        let branches = branch_list(&repo);
        assert!(
            branches.contains("develop"),
            "the pre-existing branch must survive the deferred removal: {branches}"
        );
    }

    /// A panicking worktree-remove worker still posts
    /// `WorktreeRemoveCompleted { result: Err(_) }`; the handler then clears the
    /// pending state and surfaces the failure.
    #[test]
    fn worktree_remove_panic_posts_failure_event_and_clears_pending() {
        let (mut engine, _tmp) = test_engine();

        // Pre-load the pending state as `begin_delete_session` would.
        engine.pending_deletions.insert("s1".to_string());
        engine
            .deletion_busy_messages
            .insert("s1".to_string(), "Removing worktree…".to_string().into());

        // Spawn a thread that mimics the catch_unwind wrapper in
        // `begin_delete_session` but with a deliberately panicking body.
        let tx = engine.worker_tx.clone();
        let sid = "s1".to_string();
        let handle = std::thread::spawn(move || {
            use std::panic::AssertUnwindSafe;
            let result = std::panic::catch_unwind(AssertUnwindSafe(
                || -> Result<crate::engine::RemovedBranches, StatusText> {
                    panic!("simulated git failure");
                },
            ))
            .unwrap_or_else(|payload| {
                let reason = crate::engine::format_panic_payload(&*payload);
                Err(StatusText::plain(format!("Worker panicked: {reason}")))
            });
            let _ = tx.send(crate::worker::WorkerEvent::WorktreeRemoveCompleted {
                session_id: sid,
                result,
                kept_reason: None,
            });
        });
        handle
            .join()
            .expect("thread should not panic at outer level");

        let event = engine
            .worker_rx
            .try_recv()
            .expect("WorktreeRemoveCompleted must be on the channel");
        let reaction = engine.process_worker_event(event);

        assert!(
            !engine.pending_deletions.contains("s1"),
            "pending_deletions must be cleared after a panicked removal"
        );
        assert!(
            !engine.deletion_busy_messages.contains_key("s1"),
            "deletion_busy_messages must be cleared after a panicked removal"
        );

        // The reaction must be the failure variant so the UI surfaces the error.
        match reaction {
            EventReaction::WorktreeRemoveFailed {
                session_id,
                message,
            } => {
                assert_eq!(session_id, "s1");
                assert!(
                    message.contains("simulated git failure"),
                    "failure message must include the panic reason; got: {message}"
                );
            }
            other => panic!(
                "expected WorktreeRemoveFailed after a panicked removal, got {}",
                reaction_kind(&other)
            ),
        }
    }

    #[test]
    fn kept_after_wait_for_worktree_gives_one_instruction_and_names_folder_once() {
        let folder = "/tmp/wt/stuck";
        let occupant = super::super::pending_removals::Occupant::Agent {
            id: "a1".into(),
            label: "a".into(),
            directory: folder.into(),
            kind: crate::model::AgentWorkspaceKind::Managed,
            exact: true,
        }
        .reason_for(std::path::Path::new(folder));
        let kept = kept_after_wait(RemovalPlace::Worktree, folder, occupant).into_prose();
        let kept_plain = kept.plain();
        assert_eq!(
            kept_plain.matches(folder).count(),
            1,
            "worktree kept message must name folder once: {kept_plain}"
        );
        assert!(
            kept_plain.contains("delete that agent first"),
            "must keep occupant instruction: {kept_plain}"
        );
        assert!(
            !kept_plain.contains("Remove it from the worktree manager"),
            "must not append a second instruction when occupant already instructs: {kept_plain}"
        );
        assert!(
            kept.segments().contains(&crate::prose::ProseSegment::Name {
                name: folder.into(),
                quoted: false,
            }) && kept.segments().contains(&crate::prose::ProseSegment::Name {
                name: "a".into(),
                quoted: true,
            }),
            "kept_after_wait must keep folder and occupant as chips: {:?}",
            kept.segments()
        );

        let needs = KeptReason::NeedsInstruction("an agent is being created in it".into());
        let kept_needs = kept_after_wait(RemovalPlace::Worktree, folder, needs).plain();
        assert_eq!(
            kept_needs.matches(folder).count(),
            1,
            "worktree kept message must name folder once: {kept_needs}"
        );
        assert_eq!(
            kept_needs
                .matches("Remove it from the worktree manager once that has finished")
                .count(),
            1,
            "must append one instruction when occupant lacks one: {kept_needs}"
        );
    }

    #[test]
    fn agent_delete_kept_worktree_keeps_occupant_and_folder_as_chips() {
        use crate::prose::ProseSegment;
        let (mut engine, tmp) = test_engine();
        let folder = tmp.path().join("wt-occupied");
        std::fs::create_dir_all(&folder).unwrap();
        let folder_str = folder.to_string_lossy().into_owned();
        let short = crate::home_path::shorten_home(&folder);

        let mut deleted = sample_session("s-del", "p1", "gone");
        deleted.workspace.as_managed_mut().unwrap().worktree_path = folder_str.clone();
        let mut occupant =
            crate::engine::test_support::sample_standalone_session("s-occ", &folder_str);
        occupant.title = Some("solo".to_string());
        engine.sessions.push(occupant);

        let managed = deleted.workspace.as_managed().unwrap().clone();
        engine.dispatch_deferred_worktree_removal(crate::engine::DeferredWorktreeRemoval {
            session_id: "s-del".into(),
            project_path: tmp.path().to_string_lossy().into_owned(),
            managed,
            branches: crate::branch_history::BranchPlan::default(),
            busy_message: "Deleting agent...".into(),
            processes: crate::engine::RemovalProcesses::none(),
        });
        let event = engine
            .worker_rx
            .try_recv()
            .expect("WorktreeRemoveCompleted queued");
        let reaction = engine.process_worker_event(event);
        let EventReaction::WorktreeRemoveFailed { message, .. } = reaction else {
            panic!(
                "expected WorktreeRemoveFailed, got {}",
                reaction_kind(&reaction)
            );
        };
        let final_text = crate::wire::delete_session_failure_message(None, &message);
        let segments = final_text
            .segments()
            .expect("agent-delete kept worktree must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short.clone(),
                quoted: false,
            }),
            "folder must be a chip segment: {segments:?}"
        );
        assert!(
            segments.contains(&ProseSegment::Name {
                name: "solo".into(),
                quoted: true,
            }),
            "occupant name must be a chip segment: {segments:?}"
        );
        assert_eq!(
            final_text.message().matches(&short).count(),
            1,
            "same-folder occupant must name the folder once: {final_text}"
        );
    }
}
