//! Engine lifecycle housekeeping shared by all surfaces: detecting and cleaning
//! up exited PTY child processes, both agent providers and companion terminals.
//! The headless-safe cleanup every engine loop calls each tick, so an exited
//! agent or terminal does not linger in `providers` or `companion_terminals`,
//! and therefore in the `ViewModel`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::model::{AgentSession, SessionStatus, TerminalOwner};
use crate::pty::PtyClient;
use crate::tab_verdict::TabRunEnding;
use crate::text::count_of;

use super::Engine;

/// How long an agent PTY may stay unpruned while the two facts prune needs, a
/// fully drained terminal buffer and the child's exit STATUS, are still arriving.
///
/// Neither signal implies the other. `try_wait` reaps the child the instant it
/// becomes waitable; the reader thread sets `is_exited` at EOF on the PTY read
/// side, the only moment all of the child's output is guaranteed to be in the
/// terminal buffer. Prune needs both, and each direction loses something real:
///
/// - Reaped but not drained: the crash excerpt is read off a buffer the reader
///   has not finished filling, and `try_wait` yields the status exactly once, so
///   the agent is reported as exited with an empty excerpt.
/// - Drained but not reaped: the exit status is `None` and every decision keyed
///   on it takes its unknown branch, so `clean_exit_closes_tab_row` cannot fire
///   and an extra tab whose CLI exited cleanly keeps a dead row. The kernel
///   closes a dying task's descriptors before making it waitable, so EOF really
///   can land first.
///
/// Prune therefore waits for both and falls back to whichever clock it has once
/// this grace expires. The fallback cannot be dropped in either direction: a
/// surviving grandchild holding the PTY slave open means the read side never
/// EOFs, and a child that closes its own descriptors and keeps running is never
/// reaped, so waiting on one fact alone would leak that provider forever.
///
/// The value is the smallest that is both invisible in the normal case, where
/// EOF lands within microseconds of the exit and prune fires on the next engine
/// tick without the grace being consulted, and far more than a scheduler needs,
/// since the deferral is re-evaluated every tick. It is also the ceiling on how
/// long a PTY held open by a grandchild lingers, which is why it is not larger.
pub(super) const REAPED_DRAIN_GRACE: Duration = Duration::from_millis(250);

/// Whether an agent PTY whose child is on its way out is ready to be pruned,
/// given whether its exit status is known (the child has been reaped), how long
/// ago its reader thread reached EOF (so the terminal buffer is complete), and
/// how long ago the child was reaped.
///
/// Prune once both facts are held, or once either clock has run past
/// [`REAPED_DRAIN_GRACE`]. Holding out for both protects the two things prune
/// consumes exactly once and can never re-read, the crash excerpt and the exit
/// status; the grace is the safety valve, so a PTY that will never supply the
/// missing half cannot wedge the prune forever.
///
/// `since_eof` is `Some` exactly when the reader is at end of input, so it
/// carries both that fact and the clock that bounds it.
pub(super) fn agent_pty_ready_to_prune(
    exit_success: Option<bool>,
    since_eof: Option<Duration>,
    since_reap: Option<Duration>,
) -> bool {
    if exit_success.is_some() && since_eof.is_some() {
        return true;
    }
    [since_eof, since_reap]
        .into_iter()
        .flatten()
        .any(|elapsed| elapsed >= REAPED_DRAIN_GRACE)
}

/// How briefly a launched provider may run before its exit counts as the tab's
/// last run ending BADLY, whatever its exit status.
///
/// The gate that stops a dormant tab from relaunching on every passive attach
/// keys on a launch failure or a non-zero exit, and a provider that comes up and
/// quits immediately with status 0 satisfies neither: a wrong subcommand a CLI
/// answers with a usage line, a wrapper script that checks something and ends, a
/// resume against a conversation that is not there. Without this window,
/// selecting the agent starts it, it exits, and the next click does the same
/// thing again with nothing on screen ever explaining it.
///
/// The window is judged on the run's own length rather than on how it ended,
/// because the exit status is exactly the fact that carries no information here.
/// It breaks a loop only a surface that starts a tab because somebody looked at
/// it can enter; where a start is always explicit it costs nothing, because an
/// explicit start clears the tab's verdict. The verdict is enforced server-side,
/// so no client can forget it or talk past it.
///
/// One shape is an accepted false positive: a provider that double-forks,
/// exiting its foreground process while the real session runs on, records a
/// failed run on every launch, because dux judges the child it spawned. No
/// supported provider has that shape.
///
/// Input is the fact that separates a person quitting from a provider that
/// never started, so any write somebody sent the run counts, a macro or a click
/// as much as a keystroke (see [`Engine::pty_run_was_used`]).
pub const RAPID_EXIT_WINDOW: Duration = Duration::from_secs(5);

/// Whether anybody sent a run any input (see [`Engine::pty_run_was_used`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunUse {
    /// Somebody sent the run input: a keystroke, a macro or a click.
    Used,
    /// Nobody sent the run anything.
    Untouched,
}

/// Whether a finished run ended badly by virtue of how BRIEF it was: shorter
/// than [`RAPID_EXIT_WINDOW`] and never sent any input.
///
/// Input is the exemption because it is the one thing that separates "this
/// never worked" from "the user opened it and quit": quitting a CLI means
/// sending it `/exit`, `q`, or Ctrl-C, typed or from a macro, and a run that a
/// person spoke to is a run that came up. A run still in flight (`None`) has no
/// verdict to give.
///
/// Pure, so the policy is testable without waiting out a real window.
pub(crate) fn rapid_exit_ends_run_badly(run_duration: Option<Duration>, run_use: RunUse) -> bool {
    run_use == RunUse::Untouched && run_duration.is_some_and(|ran_for| ran_for < RAPID_EXIT_WINDOW)
}

/// The provider's last words when a RESUME run was REFUSED, or `None` when this
/// exit was not one.
///
/// The shape a refusal has: the launch asked the provider to continue a previous
/// conversation, the provider printed why it would not, it quit before anybody
/// sent it any input, and it was over in a blink. A resume that ran a real
/// conversation and ended later is not this, which is why the rapid-exit rule is
/// asked here rather than re-derived: a session that lasted an hour is a session
/// ending.
///
/// The EXIT STATUS is deliberately no part of it. CLIs disagree about how to
/// report "there is nothing here to continue": some exit non-zero, and some
/// print a banner saying so and exit 0. Requiring a failure status threw away
/// the words of every provider in the second group, which is the whole message
/// the user needed.
///
/// Provider-agnostic by construction: the excerpt is whatever the CLI left on
/// screen, and nothing in dux reads it.
///
/// REACHABLE ONLY FOR A REFUSAL THAT LEFT READABLE TEXT ON SCREEN.
/// The resume-fallback sweep runs before the prune, and a resumed provider that
/// exited having printed nothing a human could read (a blank screen, or only
/// escape sequences and whitespace) is read as "there was nothing to resume":
/// the sweep relaunches fresh and this exit never reaches the prune at all. Any
/// refusal with words in it, one line included, arrives here to be quoted. Said
/// out loud here, and in the docs, because a rule nobody wrote down is a mystery
/// the first time it bites.
pub(super) fn refused_resume_excerpt(
    start: crate::model::ConversationStart,
    run_duration: Option<Duration>,
    run_use: RunUse,
    verdict_excerpt: &[String],
) -> Option<Vec<String>> {
    if !start.is_resume()
        || !rapid_exit_ends_run_badly(run_duration, run_use)
        || verdict_excerpt.iter().all(|line| line.trim().is_empty())
    {
        return None;
    }
    Some(verdict_excerpt.to_vec())
}

/// Say in the log when a closed PTY's session still has members once its
/// leader is gone. A plain close or detach keeps ordinary terminal behaviour:
/// a `nohup`ed or disowned job is allowed to outlive its terminal, as it would
/// a closed terminal window. It is still a process the user may not know is
/// running, so its name goes in the log. Off the calling thread, because the
/// look is a walk over the process table.
fn log_session_survivors_after_close(
    session: crate::process_sessions::ProcessSession,
    label: &str,
) {
    let thread_label = label.to_string();
    let spawned = std::thread::Builder::new()
        .name("pty-close-survivors".to_string())
        .spawn(move || {
            let label = thread_label;
            let survivors = crate::process_sessions::members(
                &crate::process_sessions::read_process_table(),
                &[session],
                &[],
                std::process::id(),
            );
            if !survivors.is_empty() {
                crate::logger::info(&format!(
                    "closed \"{label}\", but what it started is still running in its session \
                     (as it would after closing a terminal window): {}",
                    crate::process_sessions::describe(&survivors)
                ));
            }
        });
    if let Err(err) = spawned {
        crate::logger::debug(&format!(
            "could not look for processes left behind by \"{label}\": {err}"
        ));
    }
}

/// Which kind of PTY was pruned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrunedPtyKind {
    /// An agent tab's provider.
    Agent,
    /// A companion terminal.
    Terminal,
}

/// A request to remove an agent's worktree, deferred until that agent's PTY has
/// actually exited, so files are never deleted out from under a still-running
/// process (which would also risk git-lock failures). Carried on the agent's
/// [`TerminatingPty`] and dispatched by `reap_terminating_ptys` once the PTY is
/// reaped. `None` for terminals and for keep-worktree deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredWorktreeRemoval {
    pub(crate) session_id: String,
    pub(crate) project_path: String,
    /// The managed working copy to remove, captured whole at delete time: the
    /// worktree path, the current branch, the branch the agent was born on
    /// (deleted too when it differs, or a drifted agent leaves its birth branch
    /// behind) and where the branch came from, which decides whether the removal
    /// may delete branches at all, since dux deletes only what it created.
    ///
    /// Carried as a whole [`crate::model::ManagedWorkspace`] rather than loose
    /// fields so that a standalone agent cannot produce one: a folder workspace
    /// has no value of this type to offer, so no delete of a standalone agent
    /// can construct a removal for the user's folder.
    pub managed: crate::model::ManagedWorkspace,
    /// What the removal does with the agent's branches, decided when the
    /// delete was requested and carried unchanged to the worker.
    pub branches: crate::branch_history::BranchPlan,
    /// The Busy status message to show while the removal runs (set when the
    /// worker is finally spawned, after the PTY is reaped).
    pub busy_message: crate::status_text::StatusText,
    /// Everything dux started for the agent, to be ended before git removes a
    /// single file. See [`RemovalProcesses`].
    pub processes: RemovalProcesses,
}

/// The processes a worktree removal must see gone before it starts: every
/// session dux started for the agent (each tab's PTY, each companion
/// terminal's, any startup command's), plus whatever was running below them
/// when the delete began.
///
/// The PTY barrier waits for each LEADER; that is not the agent's exit. A
/// dev server a CLI or a shell left running keeps writing into the worktree
/// after its parent is gone, and `git worktree remove --force` then fails with
/// "Directory not empty" halfway through, with the registration already gone
/// and a folder left behind. The removal worker ends all of it first, off the
/// UI thread, bounded by `grace` plus [`crate::process_sessions::KILL_SETTLE`].
#[derive(Clone)]
pub struct RemovalProcesses {
    pub(crate) sessions: Vec<crate::process_sessions::ProcessSession>,
    /// The members found BEFORE anything was asked to exit, filled in by the
    /// thread that then sends the polite signals. A member that called
    /// `setsid` is tied to the agent only by its parent, and that link is cut
    /// once the parent exits, so it is found here or not at all.
    pub snapshot:
        std::sync::Arc<std::sync::OnceLock<Vec<crate::process_sessions::ProcessIdentity>>>,
    /// The configured close grace: how long the processes are given to go
    /// after SIGTERM before SIGKILL.
    pub grace: Duration,
}

impl RemovalProcesses {
    /// No sessions to end and an already-complete snapshot: the removal of a
    /// worktree nothing of dux's ever ran in.
    pub fn none() -> Self {
        let snapshot = std::sync::OnceLock::new();
        let _ = snapshot.set(Vec::new());
        Self {
            sessions: Vec::new(),
            snapshot: std::sync::Arc::new(snapshot),
            grace: Duration::ZERO,
        }
    }
}

impl Default for RemovalProcesses {
    fn default() -> Self {
        Self::none()
    }
}

impl std::fmt::Debug for RemovalProcesses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemovalProcesses")
            .field("sessions", &self.sessions)
            .field("snapshot", &self.snapshot.get())
            .field("grace", &self.grace)
            .finish()
    }
}

/// Compared on what was asked for (the sessions and the grace), never on the
/// snapshot slot, which is shared state another thread fills in.
impl PartialEq for RemovalProcesses {
    fn eq(&self, other: &Self) -> bool {
        self.sessions == other.sessions && self.grace == other.grace
    }
}

impl Eq for RemovalProcesses {}

/// How long a quit waits for the record of what its stopped children left
/// running (one process-table read per child, normally milliseconds).
const SHUTDOWN_RECORD_WAIT: Duration = Duration::from_secs(3);

/// Who a terminating PTY belonged to, recorded the moment it starts
/// terminating. Every later question about it (does a delete wait for it, does
/// a relaunch of the same provider) reads this, never the live tab table: a
/// closed tab's row and a promoted slot pointer are gone or moved by the time
/// the question is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminatingOwner {
    pub(crate) session_id: String,
    /// The provider an agent tab was running; `None` for a companion terminal.
    pub provider: Option<crate::model::ProviderKind>,
}

/// Fires once a terminating PTY has been torn down completely: reaped, or
/// force-killed, and its client dropped. A launch of the same provider in the
/// same agent waits on it, so two CLIs never share one worktree and one
/// conversation.
#[derive(Debug, Clone, Default)]
pub struct PtyGone(std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>);

impl PtyGone {
    /// Wait up to `timeout` for the PTY to be gone. `true` when it is.
    pub fn wait(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.0;
        let guard = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (guard, _) = cvar
            .wait_timeout_while(guard, timeout, |gone| !*gone)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard
    }

    fn fire(&self) {
        let (lock, cvar) = &*self.0;
        *lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        cvar.notify_all();
    }
}

/// The firing half of [`PtyGone`], held as a [`TerminatingPty`]'s LAST field so
/// it drops after the client: the signal means the client's own teardown (its
/// SIGKILL and reap) has finished, not merely begun.
#[derive(Debug, Default)]
pub struct PtyGoneNotice(PtyGone);

impl PtyGoneNotice {
    pub(crate) fn signal(&self) -> PtyGone {
        self.0.clone()
    }
}

impl Drop for PtyGoneNotice {
    fn drop(&mut self) {
        self.0.fire();
    }
}

/// A PTY that was `SIGTERMed` by an individual delete/close and is being given a
/// grace period to exit before being force-killed. Held (not dropped) because
/// `PtyClient::drop` hard-kills with no grace; `reap_terminating_ptys` drops it
/// once it exits or its deadline passes. This is the non-blocking, per-PTY
/// counterpart to `shutdown_ptys`'s whole-app blocking wait.
pub struct TerminatingPty {
    pub(crate) client: PtyClient,
    pub(crate) deadline: Instant,
    pub(crate) kind: PrunedPtyKind,
    /// Tab id (agent) or terminal id (companion terminal).
    pub id: String,
    pub(crate) label: String,
    /// The agent this PTY belonged to, captured when it started terminating.
    /// `None` for a project or standalone terminal.
    pub owner: Option<TerminatingOwner>,
    /// Declared LAST so it fires after `client` has dropped. See
    /// [`PtyGoneNotice`].
    pub gone: PtyGoneNotice,
}

impl std::fmt::Debug for TerminatingPty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminatingPty")
            .field("deadline", &self.deadline)
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("label", &self.label)
            .field("owner", &self.owner)
            .field("gone", &self.gone)
            .finish_non_exhaustive()
    }
}

/// The result of a user-initiated `Engine::kill_tab_runtime` teardown, so a
/// surface can drive its focus/status work off the decision instead of
/// re-deriving it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KillTabRuntimeOutcome {
    /// True when there was a live provider to kill, or a working-copy recreate
    /// was waiting to start the tab again (it now stays stopped); `false` is an
    /// idempotent no-op (already gone).
    pub killed: bool,
    /// The session that owns the killed tab, resolved through the session's
    /// slot pointer for a first tab and through the tab's own row for an extra
    /// one, or `None` for an unknown tab.
    pub session_id: Option<String>,
    /// True when the kill detached the agent (its last live tab is gone, so the
    /// session is now `Detached` and its auto-reopen intent cleared).
    pub detached: bool,
}

/// A PTY that `prune_exited_ptys` removed because its child process exited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunedPty {
    /// Whether an agent tab or a terminal was pruned.
    pub kind: PrunedPtyKind,
    /// The tab id (for an agent, the id of whichever tab exited) or terminal
    /// id (for a companion terminal).
    pub id: String,
    /// Who owned the pruned PTY: `Session(sid)` for an agent tab or a
    /// session-owned companion terminal, `Project(pid)` for a project terminal,
    /// `None` only for an orphan whose owner could not be resolved.
    pub owner: Option<TerminalOwner>,
    /// True when this exit detached the agent, i.e. it was the agent's LAST live
    /// tab, so the session is now Detached. Surfaces show the workspace-wide
    /// "Agent exited" notice for this; a tab exit that leaves siblings running
    /// (`false`) gets a quiet, scoped "tab exited" notice instead. Always `false`
    /// for a companion terminal.
    pub agent_detached: bool,
    /// A human-facing label: the agent's branch name (session-slot tab), a
    /// "{provider} on {branch}" descriptor (extra tab), or the terminal's label
    /// (companion terminal).
    pub label: String,
    /// True when the exit also closed the tab, deleting its `agent_tabs` row: a
    /// status-0 exit is the user deliberately ending that conversation, and its
    /// history lives in the worktree rather than the row. The slot tab hands the
    /// slot to a sibling on its way out. Always `false` for the agent's last
    /// remaining tab, for a non-zero or unknown exit, whose dormant screen is
    /// the crash-diagnosis surface, and for a companion terminal.
    pub tab_closed: bool,
    /// The reaped child's exit-success (`Some(true)` clean, `Some(false)`
    /// non-zero, `None` when only EOF was observed without a status). Captured
    /// at reap time because `try_wait` yields the status exactly once; carried
    /// out so a surface can key its exit message on it without a second reap.
    /// Always `None` for a companion terminal (its exit needs no status copy).
    pub exit_success: Option<bool>,
    /// True when the exited agent produced only minimal output (no scrollback,
    /// few visible lines), the "resume printed a short error and quit" shape
    /// the TUI embeds in its exit message. Captured at reap time, before
    /// `clear_tab_runtime` drops the client. Always `false` for a terminal.
    pub is_minimal: bool,
    /// The visible-text excerpt captured when `is_minimal` is true (empty
    /// otherwise, and always empty for a terminal). The TUI folds this into its
    /// exit-status message and error log; the web ignores it. Captured off the
    /// live client at reap time for the same once-only reason as `exit_success`.
    pub output_excerpt: String,
    /// The read error that ended the PTY's read side, when one did, rather than
    /// a clean end of input. It is the difference between "the child closed its
    /// end" and "dux stopped being able to read it and then killed it", and
    /// nothing else carries it: after a read error `exit_success` is almost
    /// always `None`, which reads identically to a child that simply was not
    /// reaped in time. Always `None` for a companion terminal.
    pub read_error: Option<String>,
    /// The provider's last words when this exit was a REFUSED RESUME: see
    /// [`refused_resume_excerpt`] for the shape. `Some` turns both surfaces'
    /// exit notice into the refused-resume warning, which quotes these lines;
    /// `None` leaves the ordinary exit wording alone. Always `None` for a
    /// companion terminal, which never resumes anything.
    pub refused_resume_excerpt: Option<Vec<String>>,
    /// What the agent was left with when this exit closed the tab's row, for
    /// the notice both surfaces word from [`closed_tab_exit_notice`]. `Some`
    /// exactly when `tab_closed` is, and always `None` for a companion
    /// terminal.
    pub closed_tab: Option<ClosedTabExit>,
}

/// Whether an exited tab's ending is the user quitting its agent, which
/// cancels the agent's auto-reopen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentQuit {
    /// The slot tab exited cleanly: the user quit the agent.
    Quit,
    /// An extra tab, or any crash: the auto-reopen intent stays.
    KeepIntent,
}

/// The facts `prune_exited_ptys` reads off a dying agent PTY in its first pass,
/// while the client is still in `providers`. Every one of them is gone by the
/// time the exit is acted on (`clear_tab_runtime` drops the client), and the
/// exit status and the excerpt can each be read exactly once, so they are
/// captured together rather than re-derived.
struct ExitedAgentPty {
    tab_id: TabId,
    exit_success: Option<bool>,
    /// The reaped child's exit CODE, when there was a status to read. Captured
    /// alongside `exit_success` off the same once-only `try_wait`, because the
    /// tab's verdict says the number out loud and "non-zero" is not a number.
    exit_code: Option<u32>,
    is_minimal: bool,
    output_excerpt: String,
    /// The verdict's own excerpt: the LAST few visible lines, captured at this
    /// same moment for the same once-only reason and never re-read afterwards.
    /// Separate from `output_excerpt`, which is the TUI's whole-screen
    /// minimal-output text and exists only when `is_minimal`.
    verdict_excerpt: Vec<String>,
    run_duration: Option<Duration>,
    read_error: Option<String>,
}

/// What a clean exit that CLOSED a tab's row left the agent with, captured at
/// the prune so both surfaces word the same sentence from the same facts.
///
/// The exit deletes the row, so nothing downstream can look these up again: the
/// provider is read before the teardown drops it, and the rest after the
/// promotion, which is when they are true.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedTabExit {
    /// The provider of the tab that exited.
    pub provider: String,
    /// The agent as both surfaces name it, since a tab notice for an agent the
    /// user is not looking at has to say whose tab went.
    pub agent_label: String,
    /// The provider of the tab holding the slot now, which is what the pane
    /// falls back to.
    pub slot_provider: String,
    /// How many tabs the agent has left, which is what decides whether the
    /// notice may name the tab the pane fell back to.
    pub tabs_remaining: usize,
}

/// The notice a clean exit that closed a row earns, in the one wording both
/// surfaces use.
///
/// The closing clause is only written where it is certainly true: one tab left
/// means the pane can only be showing that tab, while with siblings still up
/// the user may be looking at any of them.
pub fn closed_tab_exit_notice(exit: &ClosedTabExit) -> crate::status_text::StatusText {
    let head = crate::status_text![
        "Tab (",
        n(exit.provider),
        ") of agent ",
        q(exit.agent_label),
        " exited cleanly and was closed"
    ];
    if exit.tabs_remaining == 1 {
        crate::status_text![
            head,
            "; the pane now shows its ",
            n(exit.slot_provider),
            " tab."
        ]
    } else {
        crate::status_text![head, "."]
    }
}

/// The workspace-wide notice an agent's LAST live tab exiting earns, in the one
/// wording both surfaces use.
///
/// It is a fact about the workspace rather than about whatever is on screen, so
/// neither surface may make it conditional on looking at that agent: the browser
/// raises it for any agent, and the terminal UI's richer selected-agent line is
/// an addition to this rather than a replacement for it.
///
/// A resume the provider REFUSED is the one exit whose reason is already on
/// screen and about to be thrown away with the pane, so the notice quotes the
/// CLI's own last words and names `remedy`, which is the only part that differs
/// per surface because the way back does.
pub fn detached_agent_notice(pruned: &PrunedPty, remedy: &str) -> crate::status_text::StatusText {
    refused_resume_notice(pruned, remedy)
        .unwrap_or_else(|| crate::status_text![agent_exited_head(&pruned.label), "."])
}

/// The same notice, for a surface that also knows a companion terminal of the
/// same session is still running.
///
/// Shares its head with [`detached_agent_notice`] rather than writing its own:
/// the two surfaces must word this exit the same way, naming the agent and what
/// survived it. A refused resume still wins, because what the provider said is
/// the more useful sentence and the terminal is beside the point there.
pub fn agent_exit_with_companion_notice(
    pruned: &PrunedPty,
    remedy: &str,
) -> crate::status_text::StatusText {
    refused_resume_notice(pruned, remedy).unwrap_or_else(|| {
        crate::status_text![
            agent_exited_head(&pruned.label),
            format!(", and its companion terminal is still running. {}", remedy)
        ]
    })
}

/// The fact itself, with no full stop, so the sentences that continue past it
/// can.
fn agent_exited_head(label: &str) -> crate::status_text::StatusText {
    crate::status_text!["Agent ", q(label), " exited"]
}

/// The provider's own last words, when this exit was a resume it refused.
fn refused_resume_notice(
    pruned: &PrunedPty,
    remedy: &str,
) -> Option<crate::status_text::StatusText> {
    crate::tab_verdict::refused_resume_warning(
        &pruned.label,
        pruned.refused_resume_excerpt.as_deref()?,
        remedy,
    )
}

/// The notice a closed terminal earns, in the one wording both surfaces use.
///
/// Closing a terminal is destructive and the row leaving the sidebar is too
/// small to stand in for the confirmation, so the sentence says what went with
/// it as well as what was closed.
pub fn closed_terminal_notice(label: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "Closed terminal ",
        q(label),
        ". Its shell has stopped, so anything that was running in it \
         is gone."
    ]
}

/// The sentence a closed row of terminals is confirmed with: the row by the
/// name it went by, how many other tabs ended with it, and that whatever ran in
/// them is gone. A row of one tab reads as the one terminal it was.
pub fn closed_terminal_row_notice(name: &str, tabs: usize) -> crate::status_text::StatusText {
    let others = match tabs.saturating_sub(1) {
        0 => return closed_terminal_notice(name),
        1 => "its other tab".to_string(),
        more => format!("its other {more} tabs"),
    };
    crate::status_text![
        "Closed terminal ",
        q(name),
        format!(
            " and {others}. Their shells have stopped, so anything that was running \
             in them is gone."
        )
    ]
}

/// Whether an exited agent tab's row should be closed along with the prune: any
/// tab but the agent's LAST remaining one, that exited with status 0 and whose
/// run did not end badly for any other reason. The one shared rule every
/// surface's exit path consults.
///
/// The slot tab is not privileged here: a clean exit closes it and the leftmost other tab
/// takes the slot, the same promotion a user-initiated close
/// runs. Only the last remaining tab keeps its row, because an agent always has
/// a first tab and that exit is the agent's detach instead.
///
/// `ended_badly` is the same verdict the prune records for the tab, asked here
/// so the two cannot disagree about one exit. Closing the row of a run that
/// ended badly would throw away both the diagnosis surface the verdict exists
/// for and the verdict itself, since removing a row clears the recorded failure.
///
/// `refused_resume` is a row-keeping answer of its own: the provider came up,
/// said why it would not continue, and quit, and that dormant row is where those
/// words are readable. The resume-fallback sweep hands such an exit here
/// deliberately (`ResumeFallbackDecision::DropSpokenExit`) rather than
/// relaunching, so the row it counts on must survive whatever else is true.
pub fn clean_exit_closes_tab_row(exit: TabExit) -> bool {
    !exit.is_only_tab
        && exit.exit_success == Some(true)
        && !exit.ended_badly
        && !exit.refused_resume
}

/// What [`clean_exit_closes_tab_row`] weighs about one exited tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabExit {
    /// The tab is its agent's last remaining one.
    pub(crate) is_only_tab: bool,
    /// The exit status's success, `None` when it is unknown.
    pub exit_success: Option<bool>,
    /// The run ended badly (see [`rapid_exit_ends_run_badly`]).
    pub(crate) ended_badly: bool,
    /// The provider refused to resume and said why.
    pub(crate) refused_resume: bool,
}

/// A deferred worktree removal that must wait for a WHOLE GROUP of an agent's
/// tab PTYs (Main plus every extra tab) to reap before it fires, closing the
/// gap where removing the worktree after only the first tab exits could delete
/// files out from under a still-running sibling tab (a git-lock race). Each of
/// the session's terminating tab entries is listed in `pending_ids`;
/// `reap_terminating_ptys` removes ids as they reap (clean exit OR force-kill)
/// and dispatches `removal` exactly once, when `pending_ids` empties.
#[derive(Debug)]
pub struct GroupWorktreeRemoval {
    pub(crate) pending_ids: std::collections::HashSet<String>,
    pub(crate) removal: DeferredWorktreeRemoval,
}

/// What a working-copy recreate does with the agent's tabs once the
/// checkout has landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabsAfterRecreate {
    /// Start the tabs that were running again.
    Restart,
    /// Leave every tab as it is.
    Leave,
}

/// Whether the fresh launch a resume fell back to got started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FreshLaunch {
    /// The fresh launch was dispatched.
    Started,
    /// dux could not start it.
    Failed,
}

/// Why a working-copy recreate's waiting tab restarts are called off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RestartsStop {
    /// The agent was stopped on purpose.
    AgentStopped,
    /// The agent was deleted.
    AgentDeleted,
}

/// A detach asked for from outside the agent's own app: every live tab of one
/// session was `SIGTERMed` together and the session is already marked `Detached`.
///
/// The barrier that keeps ONE outcome sentence per detach however many tabs the
/// agent had, the same shape [`GroupWorktreeRemoval`] uses for a multi-tab
/// delete: [`Engine::reap_terminating_ptys`] drops each tab id as it reaps and
/// emits the keyed final only once the set empties.
#[derive(Debug)]
pub struct PendingDetach {
    pub(crate) session_id: String,
    /// The agent's display label, captured at request time so the outcome names
    /// the agent even if the row has since been renamed or removed.
    pub label: String,
    /// The tab ids still to be reaped.
    pub(crate) pending_ids: std::collections::HashSet<String>,
    /// True once ANY of the agent's tabs had to be force-killed. One forced tab
    /// makes the whole agent's outcome forced: the detach promised a polite
    /// shutdown and did not get one, and saying otherwise would be a lie about
    /// whatever that tab was in the middle of.
    pub forced: bool,
    /// The grace the request promised, so the forced sentence quotes the number
    /// the confirmation quoted rather than re-reading a config that may have
    /// changed while the child was being waited on.
    pub grace_seconds: u64,
    /// Who the outcome is for, captured from `Engine::current_origin` when the
    /// request came in. It must travel here rather than be re-read: the reaper
    /// runs ticks later, with the origin long reset to `All`, and a final
    /// broadcast to everybody would answer a question only one browser tab
    /// asked. The busy this replaces was scoped the same way, so scoping the
    /// final is what keeps the spinner and its answer on one screen.
    pub scope: crate::statusline::StatusScope,
}

/// The tabs a recreate is restarting so they continue in the recreated copy:
/// every one was `SIGTERMed` together when the checkout landed, and none starts
/// again until the last of them has reaped, so a sibling of the same CLI still
/// shutting down cannot take the conversation from the one that should get it.
///
/// The same barrier shape [`PendingDetach`] uses: [`Engine::reap_terminating_ptys`]
/// drops each tab id as it reaps, and [`Engine::sweep_recreate_restarts`]
/// starts the tabs and resolves the recreate's own op once the set is empty, so
/// the one spinner the user saw spans the checkout and the restart.
#[derive(Debug)]
pub struct PendingTabRestart {
    pub(crate) session_id: String,
    /// The recreate's op, still unresolved: its final names the branch outcome
    /// and every tab this restarted.
    pub op: crate::engine::HandlerStatusOp<crate::engine::RecreateOutcome>,
    /// The checkout's own answer.
    pub branch: crate::working_copy::RecreatedBranch,
    /// The tabs live when the checkout landed, for the sentences about the ones
    /// this leaves alone.
    pub live: crate::working_copy::RunningTabs,
    /// The tabs to start again, in strip order, each with the provider it was
    /// running.
    pub tabs: Vec<(TabId, crate::model::ProviderKind)>,
    /// The tab ids still to be reaped.
    pub(crate) pending_ids: std::collections::HashSet<String>,
    /// True once any of the old processes had to be force-killed.
    pub forced: bool,
    /// The grace the old processes were given, for the forced sentence.
    pub grace_seconds: u64,
    /// The tabs somebody stopped or closed, or whose agent they stopped, while
    /// the old processes shut down: the stop is the newer request, so these do
    /// not start again.
    pub stopped: std::collections::HashSet<TabId>,
    /// Set when the agent was deleted meanwhile: nothing starts again.
    pub(crate) agent_deleted: bool,
    /// What happened to each tab so far; complete once every launch answered.
    pub report: crate::working_copy::TabRestartReport,
    /// Set once the launches have been dispatched.
    pub dispatched: bool,
    /// The launches dispatched and not yet answered: a launch only on its way
    /// may still fail, so nothing is reported until it has come up or failed.
    pub launching: std::collections::HashMap<TabId, RestartLaunch>,
    /// The tabs that came up resuming, each with its provider, waiting for the
    /// resume fallback to know whether the conversation really continued.
    pub resuming: std::collections::HashMap<TabId, String>,
}

/// One launch a restart dispatched and is waiting on.
#[derive(Debug)]
pub struct RestartLaunch {
    pub provider: String,
    /// Whether it resumes the conversation.
    pub resume: bool,
    /// Whether it is the fresh launch the resume fallback started after the
    /// resume did not take.
    pub(crate) fell_back: bool,
}

/// How a resumed restart turned out, once the resume fallback can no longer
/// change it.
enum ResumedRestart {
    /// Running, with readable text on screen: the conversation continued.
    Continued,
    /// Exited after saying something, which its tab keeps on screen.
    Ended,
    /// Torn down by somebody's stop or close.
    Stopped,
}

/// What one [`Engine::sweep_recreate_restarts`] pass produced: the launch
/// reactions to apply through the surface's own launch pipeline, and the finals
/// of the recreates whose restart is complete.
#[derive(Debug, Default)]
pub struct RecreateRestartSweep {
    /// The relaunches the sweep dispatched, for the surface to apply.
    pub launches: Vec<crate::engine::EventReaction>,
    /// The finals of the recreates whose restart is complete.
    pub finals: Vec<crate::engine::ResolvedFinal>,
}

/// What [`Engine::begin_detach_session`] did, so a surface can raise the busy or
/// say why there was nothing to do without re-deriving either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DetachSessionOutcome {
    /// No such agent (a stale row id from a client that has not caught up).
    UnknownSession,
    /// The agent has no live process, so there is nothing to ask to shut down.
    NotRunning {
        /// The agent's name, for the sentence.
        label: String,
    },
    /// Every live tab was asked to shut down and the agent is already listed as
    /// `Detached`; the reaper resolves `key` when the last of them is gone.
    Started {
        /// The agent's name, for the sentence.
        label: String,
        /// The status key correlating the busy with the reaper's eventual final.
        key: String,
        /// The wait the request promised, in seconds.
        grace_seconds: u64,
        /// The busy sentence to show while the wait runs, built from parts so
        /// the web's busy toast chips the agent's name; the terminal UI prints
        /// its plain message.
        busy: crate::status_text::StatusText,
    },
}

/// What [`Engine::force_detach_session`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForceDetachOutcome {
    /// No such agent.
    UnknownSession,
    /// Nothing of the agent was running, so nothing was stopped.
    NotRunning {
        /// The agent's name, for the sentence.
        label: String,
    },
    /// Every process the agent had is gone. `clear_key` is set when this
    /// overtook a polite detach whose spinner the caller must now retire.
    Stopped {
        /// The agent's name, for the sentence.
        label: String,
        /// How many processes were stopped.
        stopped: usize,
        /// The polite detach's status key, when this overtook one.
        clear_key: Option<String>,
    },
}

/// What one [`Engine::reap_terminating_ptys`] pass produced. Two independent
/// outputs, returned together because a reap is one pass over one set: worktree
/// removals that were waiting on a dead process, and the finals that retire the
/// spinners of completed detach requests.
#[derive(Debug, Default)]
pub struct ReapedTerminations {
    /// Worktree removals that may run now that their agent's processes are
    /// gone.
    pub removals: Vec<DeferredWorktreeRemoval>,
    /// The finals of detach requests whose last process is gone.
    pub detach_finals: Vec<crate::engine::ResolvedFinal>,
}

/// The status key correlating a detach request's busy with the reaper's final.
/// Per session, because a detach is about the agent rather than any one tab.
pub fn detach_status_key(session_id: &str) -> String {
    format!("detach-agent:{session_id}")
}

/// The spinner shown while dux waits for the agent to exit on its own.
pub fn detach_busy_message(label: &str) -> crate::status_text::StatusText {
    crate::status_text!["Asking ", q(label), " to shut down…"]
}

/// The refusal when the agent has no live process. Loud rather than silent: the
/// row looks the same either way, so silence is indistinguishable from a failure.
pub fn detach_not_running_message(label: &str) -> crate::status_text::StatusText {
    crate::status_text![
        "Agent ",
        q(label),
        " is not running, so there is nothing to detach."
    ]
}

/// What replaces the detach spinner. Two genuinely different endings, so two
/// sentences and two tones: a clean exit is an Info that says where to pick the
/// agent up again, and a force-close is a Warning that quotes the wait it gave
/// first, because something the agent was doing was cut off mid-way.
///
/// "Forced" means the grace elapsed with the child still there and the reaper
/// had to SIGKILL it. Measured, not assumed: a child that traps and ignores the
/// SIGTERM/SIGHUP salvo really does reach that branch, and one that exits on the
/// signal really does reach the clean one. `terminate()` only signals; it does
/// not end the PTY read side, so the reaper's `is_exited` check does not
/// short-circuit a survivor into the clean branch. See
/// `detaching_reports_a_force_close_when_the_child_ignores_the_signals`, whose
/// readiness handshake is what keeps the distinction from being a race: signals
/// that land before the child's `trap` is installed kill it by default, and a
/// fixture without that wait reports clean for a child written to survive.
pub fn detach_forced_final(label: &str, grace_seconds: u64) -> crate::engine::Final {
    crate::engine::Final::warning(crate::status_text![
        "Agent ",
        q(label),
        format!(
            " did not exit within {} seconds and was \
             force-closed; it is now detached.",
            grace_seconds
        )
    ])
}

/// The keyed outcome of a detach whose every tab exited on the signal: see
/// [`detach_forced_final`] for the one that had to be force-closed.
pub fn detach_clean_final(label: &str) -> crate::engine::Final {
    crate::engine::Final::info(crate::status_text![
        "Agent ",
        q(label),
        " shut down and is now detached. Resume it from its row \
             when you need it again."
    ])
}

/// The body both surfaces' detach confirmations show, so the TUI dialog and the
/// browser dialog cannot promise different things. `grace_seconds` is read from
/// config at render time rather than baked in, because the wait is configurable.
///
/// `live_tabs` is how many of the agent's tabs are actually running. Past one it
/// earns a sentence: the menu names one agent and the act ends several
/// conversations, which is a scope the user has to be told about before
/// agreeing. Counted by liveness, because a dormant tab left over from a restart
/// keeps nothing alive. Both surfaces pass it, so neither can quietly drop it.
///
/// The TypeScript half is `lib/detachAgent.ts`; the two are pinned by a test
/// each asserting the exact sentence, so a change on one side fails visibly on
/// the side that changed.
pub fn detach_confirm_body(label: &str, grace_seconds: u64, live_tabs: usize) -> String {
    detach_confirm_prose(label, grace_seconds, live_tabs).plain()
}

/// [`detach_confirm_body`] as prose, the agent's name marked so each surface
/// draws it as a chip. The dialogs render this; the string is its plain-text
/// spelling. Pinned against the browser's `detachConfirmProse` by
/// `tests/fixtures/prose_cross_language.json`.
pub fn detach_confirm_prose(
    label: &str,
    grace_seconds: u64,
    live_tabs: usize,
) -> crate::prose::Prose {
    let mut body = crate::prose::Prose::new()
        .text("dux will ask ")
        .quoted(label)
        .text(format!(
            " to shut down and wait up to {grace_seconds} seconds \
             for it to exit before forcing it. The agent stays in the list as Detached, \
             and you can resume it later. Anything the agent is doing right now is \
             interrupted."
        ));
    if live_tabs > 1 {
        body.push_text(format!(" All {live_tabs} running tabs stop together."));
    }
    body
}

/// Outcome of [`Engine::shutdown_ptys`], so a caller can echo the result to its
/// own surface (e.g. the TUI to its restored terminal) using the same pure
/// formatters this routine logs with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShutdownReport {
    pub(crate) agents_total: usize,
    pub(crate) terminals_total: usize,
    /// Agents that exited within the grace period (the rest were `SIGKILLed`).
    pub(crate) agents_exited: usize,
    /// Terminals that exited within the grace period (the rest were `SIGKILLed`).
    pub(crate) terminals_exited: usize,
    pub(crate) elapsed: std::time::Duration,
    /// True when at least one child had to be force-killed (SIGKILL) because it
    /// had not exited by the time the grace window was up. Equivalently,
    /// `agents_exited < agents_total || terminals_exited < terminals_total`. With
    /// a grace of `0` the wait is skipped, so any not-yet-exited child sets this.
    pub timed_out: bool,
}

#[derive(Clone, Copy)]
struct ShutdownTotals {
    agents: usize,
    terminals: usize,
}

impl ShutdownTotals {
    fn is_empty(self) -> bool {
        self.agents == 0 && self.terminals == 0
    }

    fn report(self, tally: ShutdownTally, elapsed: Duration) -> ShutdownReport {
        ShutdownReport {
            agents_total: self.agents,
            terminals_total: self.terminals,
            agents_exited: tally.agents_exited,
            terminals_exited: tally.terminals_exited,
            elapsed,
            timed_out: tally.agents_exited < self.agents || tally.terminals_exited < self.terminals,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct ShutdownTally {
    agents_exited: usize,
    terminals_exited: usize,
}

fn shutdown_aborted(abort: Option<&AtomicBool>) -> bool {
    abort.is_some_and(|flag| flag.load(Ordering::SeqCst))
}

fn pty_has_exited(client: &mut PtyClient) -> bool {
    client.is_exited() || client.try_wait().is_some()
}

/// SIGKILL every child still running and wait, bounded, for each kill to
/// land, so a shutdown that reports its stragglers force-closed has actually
/// closed them. Returns how many had exited on their own.
///
/// The wait matters because a SIGKILL is delivered, not performed: the child
/// dies when the kernel next schedules it, and nothing had reaped it by the
/// time a forced quit returned and reported the children dead. Bounded by
/// [`crate::process_sessions::KILL_SETTLE`], past which a child stuck in
/// uninterruptible I/O is logged rather than waited out.
fn force_survivors_and_count_exited<'a>(clients: impl Iterator<Item = &'a mut PtyClient>) -> usize {
    let mut exited = 0;
    let mut forced: Vec<&'a mut PtyClient> = Vec::new();
    for client in clients {
        if pty_has_exited(client) {
            exited += 1;
        } else {
            client.force_terminate();
            forced.push(client);
        }
    }
    let deadline = Instant::now() + crate::process_sessions::KILL_SETTLE;
    loop {
        forced.retain_mut(|client| client.try_wait().is_none());
        if forced.is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    for client in &forced {
        crate::logger::warn(&format!(
            "a child that was sent SIGKILL at shutdown (pid {}) had still not exited after {}s",
            client
                .child_process_id()
                .map_or_else(|| "unknown".to_string(), |pid| pid.to_string()),
            crate::process_sessions::KILL_SETTLE.as_secs()
        ));
    }
    exited
}

/// The line logged (and echoed by surfaces) when graceful shutdown begins.
pub fn format_shutdown_start(
    agents: usize,
    terminals: usize,
    grace: std::time::Duration,
) -> String {
    format!(
        "Requesting {} and {} to gracefully shut down, timeout {}s.",
        count_of(agents, "agent"),
        count_of(terminals, "terminal"),
        grace.as_secs()
    )
}

/// The final line logged (and echoed) when shutdown finishes: a clean notice
/// when every child exited within the grace period, otherwise the force-closing
/// notice naming how many exited cleanly versus how many are being killed.
pub fn format_shutdown_result(report: &ShutdownReport) -> String {
    if report.timed_out {
        // saturating_sub: exited <= total always holds for a report this engine
        // builds, but the struct is public and constructible, so never risk a
        // usize underflow that would print a giant number into the log.
        let remaining_agents = report.agents_total.saturating_sub(report.agents_exited);
        let remaining_terminals = report
            .terminals_total
            .saturating_sub(report.terminals_exited);
        format!(
            "{} and {} exited successfully. Force-closing {} and {}, then exiting...",
            count_of(report.agents_exited, "agent"),
            count_of(report.terminals_exited, "terminal"),
            count_of(remaining_agents, "agent"),
            count_of(remaining_terminals, "terminal"),
        )
    } else {
        format!(
            "All {} and {} exited gracefully in {:.1}s.",
            count_of(report.agents_total, "agent"),
            count_of(report.terminals_total, "terminal"),
            report.elapsed.as_secs_f64()
        )
    }
}

impl Engine {
    /// Detect agent providers and companion terminals whose child PTY has exited,
    /// remove them from the engine, mark exited agents' sessions `Detached`, and
    /// return what was pruned (so callers can surface a status). Pure engine
    /// state mutation: no UI, no network. Safe to call every tick.
    pub fn prune_exited_ptys(&mut self) -> Vec<PrunedPty> {
        let mut pruned: Vec<PrunedPty> = self
            .collect_exited_agents()
            .into_iter()
            .map(|exited| self.prune_exited_agent(exited))
            .collect();
        self.prune_exited_terminals(&mut pruned);
        pruned
    }

    /// The agent PTYs ready to prune, with what each exit leaves to read.
    ///
    /// Agent providers, keyed by tab id. Capture each exited client's
    /// exit-success, so a clean exit can clear `desired_running` and keep a
    /// deliberately-exited agent from auto-reopening, and the minimal-output
    /// excerpt in the same pass, before `clear_tab_runtime` below drops the
    /// client and leaves nothing to re-read it from.
    ///
    /// Both are once-only reads arriving from two places in either order: the
    /// excerpt is truthful only once the reader thread has reached EOF, and
    /// the status exists only once the child has been reaped. An agent that
    /// has supplied one and not the other is left in place and reconsidered
    /// on a later tick, up to `REAPED_DRAIN_GRACE`. `PtyClient::try_wait`
    /// memoizes the status, so deferring costs nothing.
    fn collect_exited_agents(&mut self) -> Vec<ExitedAgentPty> {
        self.providers
            .iter_mut()
            .filter_map(|(id, client)| {
                // Poll for the status FIRST on every pass, so a status that
                // arrives during the deferral is picked up by the same pass that
                // acts on it.
                let status = client.try_wait();
                let exit_success = status.as_ref().map(portable_pty::ExitStatus::success);
                let exit_code = status.as_ref().map(portable_pty::ExitStatus::exit_code);
                if agent_pty_ready_to_prune(
                    exit_success,
                    client.exited_at().map(|at| at.elapsed()),
                    client.reaped_at().map(|at| at.elapsed()),
                ) {
                    let is_minimal = client.has_minimal_output(5);
                    // One read of the dying screen, shared by both consumers:
                    // the minimal-output message wants the whole thing and only
                    // when the screen was minimal, the tab's verdict wants the
                    // tail whatever it held. Reading twice is two locks for one
                    // truth.
                    let visible = client.visible_text_excerpt(usize::MAX);
                    let verdict_excerpt = crate::tab_verdict::verdict_excerpt(&visible);
                    let output_excerpt = if is_minimal { visible } else { String::new() };
                    Some(ExitedAgentPty {
                        tab_id: id.clone(),
                        exit_success,
                        exit_code,
                        is_minimal,
                        output_excerpt,
                        verdict_excerpt,
                        run_duration: client.run_duration(),
                        read_error: client.read_error().map(str::to_string),
                    })
                } else {
                    None
                }
            })
            .collect()
    }

    /// Tear down one exited agent tab and answer what the surfaces are told:
    /// whether its agent detached, whether its row closed, and why it ended.
    fn prune_exited_agent(&mut self, exited: ExitedAgentPty) -> PrunedPty {
        let ExitedAgentPty {
            tab_id,
            exit_success,
            exit_code,
            is_minimal,
            output_excerpt,
            verdict_excerpt,
            run_duration,
            read_error,
        } = exited;
        // `providers` is keyed by tab id and a tab id names no session, so
        // the owning session must be resolved through the tab index; a raw
        // id would leave the label bare and the session-state marks
        // silently no-op on the wrong key.
        let owning = self.owning_session_for_tab(tab_id.as_str());
        let is_session_slot = owning
            .as_deref()
            .is_some_and(|sid| self.is_slot_tab_of(SessionIdRef::new(sid), &tab_id));
        // When the agent itself exits, re-check its pull request now: an
        // exit commonly follows a merge, so the badge would otherwise stay
        // stale until the next background sync. Rate-limited and
        // in-flight-guarded inside the spawn.
        if is_session_slot && let Some(sid) = owning.clone() {
            self.spawn_pr_check_for_session(&sid, crate::engine::PR_CHECK_MIN_INTERVAL);
        }
        let (owner, label) = self.exited_tab_owner_and_label(owning.as_deref(), &tab_id);
        // The agent's name and this tab's own provider, read before the
        // teardown below drops the provider pin and before a promotion
        // moves the session's mirror to a sibling.
        let exited_facts = owning
            .as_deref()
            .and_then(|sid| self.exited_tab_facts(sid, &tab_id));
        // Whether anybody sent this tab input during THIS run, read before
        // the teardown below drops the marks. Both are cleared with the
        // rest of a tab's runtime, so an entry can only have been made
        // since this provider came up.
        let run_use = if self.pty_run_was_used(tab_id.as_str()) {
            RunUse::Used
        } else {
            RunUse::Untouched
        };
        // Whether THIS run asked the provider to continue a previous
        // conversation, read before the teardown below forgets it. The
        // resume-fallback candidacy cannot answer it: the sweep retires a
        // candidate that exited with real output, which is exactly the
        // refusal case, so the fact is recorded separately and lives for as
        // long as the run does.
        let was_resume = self.resumed_tab_runs.contains(&tab_id);
        // Clear every runtime map keyed by this tab through the
        // single-source helper. `running_provider_pins`, set when a live tab
        // is retargeted, would otherwise leak an entry per exited tab and
        // keep showing the old provider for this one.
        self.clear_tab_runtime(&tab_id);
        // No tab is privileged: the agent detaches only once its last live
        // tab is gone. `clear_tab_runtime` above already dropped this tab
        // from `providers`, so `any_tab_active` reflects the post-exit
        // state. Which session this exit detaches, if any, is resolved once
        // through an exhaustive match on the owner, because re-testing it
        // with a partial pattern below would be a second, silently
        // extendable ownership decision for the same question.
        // A clean exit of the session-slot tab is the "user quit the
        // agent" signal that cancels auto-reopen; an extra tab exiting
        // (or any crash) leaves the auto-reopen intent untouched.
        let quit = if is_session_slot && exit_success == Some(true) {
            AgentQuit::Quit
        } else {
            AgentQuit::KeepIntent
        };
        let agent_detached = self.detach_after_tab_exit(owner.as_ref(), quit);
        // A run ends badly either by exiting non-zero or by being over
        // within `RAPID_EXIT_WINDOW` with nobody sending it input, which says
        // the provider never came up whatever status it exited with.
        // Recorded after `clear_tab_runtime` above, which wipes the flag for
        // every deliberate end, so the verdict survives its own teardown.
        // Guarded on the tab still existing: an orphan PTY has no tab
        // anything can ask about again, so its verdict would leak.
        //
        // A resumed launch usually never reaches here, because the
        // resume-fallback sweep runs first and relaunches fresh. The one arm
        // that falls through is `DropSpokenExit`, a resume that left
        // readable text on screen and then ended, and inside the rapid
        // window with no input it is judged here like any other run.
        let ended_badly =
            exit_success == Some(false) || rapid_exit_ends_run_badly(run_duration, run_use);
        // Read before `mark_tab_run_failed` below consumes the excerpt: the
        // verdict's tail and the warning's quote are the same lines, read
        // off the same once-only capture.
        //
        // Guarded on the owning session for the same reason the verdict is:
        // an orphan's label is a bare tab id, so the sentence would name no
        // agent anybody can go and look at.
        let refused_resume = refused_resume_excerpt(
            if was_resume && owning.is_some() {
                crate::model::ConversationStart::Resume
            } else {
                crate::model::ConversationStart::Fresh
            },
            run_duration,
            run_use,
            &verdict_excerpt,
        );
        if ended_badly && owning.is_some() {
            self.record_bad_run_ending(&tab_id, exit_success, exit_code, verdict_excerpt);
        }
        // Nothing downstream can work out that this tab did not end the
        // ordinary way: the read error left no exit status, so the tab reads
        // as exited-status-unknown just like a child that was slow to reap.
        if let Some(error) = &read_error {
            crate::logger::warn(&format!(
                "tab \"{tab_id}\" ({label}) was killed after a read error, exit status unknown: {error}"
            ));
        }
        // The verdict decides the row as well as the mark, because closing
        // the row clears the recorded failure: a rapid clean exit must not
        // record a verdict and delete it again in the same breath.
        let is_only_tab = is_session_slot
            && owning
                .as_deref()
                .is_none_or(|sid| self.successor_slot_tab(SessionIdRef::new(sid)).is_none());
        let tab_closed = clean_exit_closes_tab_row(TabExit {
            is_only_tab,
            exit_success,
            ended_badly,
            refused_resume: refused_resume.is_some(),
        }) && if is_session_slot {
            self.close_exited_slot_tab_row(owning.as_deref(), &tab_id)
        } else {
            self.remove_agent_tab_row(tab_id.as_str())
        };
        // Read AFTER the close, which is when the slot and the tab count
        // are the ones the user is about to be told about.
        let closed_tab = tab_closed
            .then(|| {
                let (agent_label, provider) = exited_facts.as_ref()?;
                self.closed_tab_exit(owning.as_deref()?, agent_label, provider)
            })
            .flatten();
        PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: tab_id.as_str().to_string(),
            owner,
            agent_detached,
            label,
            tab_closed,
            exit_success,
            is_minimal,
            output_excerpt,
            read_error,
            refused_resume_excerpt: refused_resume,
            closed_tab,
        }
    }

    /// Detach the agent an exited tab belonged to once nothing of it is live,
    /// and answer whether it did. A clean exit of the slot tab is the "user
    /// quit the agent" signal that also cancels auto-reopen.
    fn detach_after_tab_exit(&mut self, owner: Option<&TerminalOwner>, quit: AgentQuit) -> bool {
        let detaching_session: Option<String> = match owner.map(crate::model::TerminalOwner::as_ref)
        {
            Some(crate::model::TerminalOwnerRef::Session(sid)) => {
                (!self.any_tab_active(sid)).then(|| sid.to_string())
            }
            // A project terminal, a standalone terminal and an orphan PTY
            // all have no session behind them to mark Detached.
            Some(
                crate::model::TerminalOwnerRef::Project(_)
                | crate::model::TerminalOwnerRef::Standalone,
            )
            | None => None,
        };
        if let Some(sid) = &detaching_session {
            if quit == AgentQuit::Quit {
                self.mark_session_desired_running(sid, crate::model::DesiredRunning::Stopped);
            }
            if self.mark_session_status(sid, SessionStatus::Detached) {
                self.update_pr_sync_sessions();
            }
        }
        detaching_session.is_some()
    }

    /// Who an exited tab belonged to, and the label its exit is reported
    /// under: the agent's name for its slot tab, "provider on agent" for an
    /// extra one, the bare tab id for an orphan.
    fn exited_tab_owner_and_label(
        &self,
        owning: Option<&str>,
        tab_id: &TabId,
    ) -> (Option<TerminalOwner>, String) {
        let Some(sid) = owning else {
            return (None, tab_id.as_str().to_string());
        };
        let session = self.sessions.iter().find(|s| s.id == sid);
        let branch = session.map_or_else(
            || sid.to_string(),
            crate::model::AgentSession::display_label,
        );
        let label = if self.is_slot_tab_of(SessionIdRef::new(sid), tab_id) {
            branch
        } else {
            // What ran, which a retarget since the launch does not change.
            let provider = match session {
                Some(session) => self
                    .tab_running_provider(session, tab_id.as_ref_id())
                    .as_str()
                    .to_string(),
                None => self
                    .agent_tabs
                    .get(tab_id)
                    .map_or_default(|t| t.provider.as_str().to_string()),
            };
            format!("{provider} on {branch}")
        };
        (Some(TerminalOwner::Session(sid.to_string())), label)
    }

    /// The agent's name and the provider an exited tab ran, or `None` when the
    /// agent is gone.
    fn exited_tab_facts(&self, session_id: &str, tab_id: &TabId) -> Option<(String, String)> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        Some((
            session.display_label(),
            self.tab_running_provider(session, tab_id.as_ref_id())
                .as_str()
                .to_string(),
        ))
    }

    /// Record why a tab's run ended badly, in priority order: a non-zero
    /// status is the most informative answer, so it wins even over a run that
    /// was also over in a blink; the rapid-exit kind is for the case whose
    /// point is that the status said nothing was wrong. An unknown status is
    /// its own answer, never a stand-in number.
    fn record_bad_run_ending(
        &mut self,
        tab_id: &TabId,
        exit_success: Option<bool>,
        exit_code: Option<u32>,
        verdict_excerpt: Vec<String>,
    ) {
        let ending = match (exit_success, exit_code) {
            (Some(false), Some(status)) => TabRunEnding::ExitedWithStatus { status },
            (Some(true), _) => TabRunEnding::RapidCleanExit,
            // A reaped child always yields a code with its status, so the
            // remaining arms are the unreaped ones: EOF with no status.
            (Some(false), None) | (None, _) => TabRunEnding::ExitedUnknownStatus,
        };
        self.mark_tab_run_failed(tab_id, ending, verdict_excerpt);
    }

    /// Companion terminals, keyed by terminal id, are pruned onto `pruned`.
    /// Companion terminals, keyed by terminal id, take the simpler "either
    /// signal" condition rather than the agents' readiness rule above: a
    /// terminal prune reads neither once-only fact that rule protects,
    /// capturing no excerpt and carrying no exit status, so deferring one
    /// would only keep a dead terminal on screen.
    fn prune_exited_terminals(&mut self, pruned: &mut Vec<PrunedPty>) {
        let exited_terminals: Vec<(String, String)> = self
            .companion_terminals
            .iter_mut()
            .filter_map(|(id, terminal)| {
                if terminal.client.is_exited() || terminal.client.try_wait().is_some() {
                    Some((id.clone(), terminal.label.clone()))
                } else {
                    None
                }
            })
            .collect();
        for (terminal_id, label) in exited_terminals {
            let owner = self
                .companion_terminals
                .get(&terminal_id)
                .map(|t| t.owner.clone());
            self.companion_terminals.remove(&terminal_id);
            self.clear_terminal_runtime(&terminal_id);
            pruned.push(PrunedPty {
                kind: PrunedPtyKind::Terminal,
                id: terminal_id,
                owner,
                agent_detached: false,
                label,
                tab_closed: false,
                // A terminal exit carries no status message, so it needs none of
                // the agent exit-message fields.
                exit_success: None,
                is_minimal: false,
                output_excerpt: String::new(),
                read_error: None,
                refused_resume_excerpt: None,
                closed_tab: None,
            });
        }
    }

    /// What a closed tab's notice is worded from, read after the row went: the
    /// slot names whichever tab the pane falls back to, and the count says
    /// whether a strip is left to show the pill leaving.
    fn closed_tab_exit(
        &self,
        session_id: &str,
        agent_label: &str,
        provider: &str,
    ) -> Option<ClosedTabExit> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        Some(ClosedTabExit {
            provider: provider.to_string(),
            agent_label: agent_label.to_string(),
            slot_provider: self
                .tab_running_provider(session, session.slot_tab_id())
                .as_str()
                .to_string(),
            tabs_remaining: self.tab_ids_for_session(session_id).len(),
        })
    }

    /// Close the row of the slot tab whose clean exit earned it, and report
    /// whether a row actually went. The slot tab hands its slot to the leftmost other tab
    /// in strip order (the same one transaction a user-initiated close runs),
    /// which deletes the outgoing row with the pointer move; an extra tab's row
    /// needs none of this and is simply removed by the caller.
    ///
    /// A promotion that cannot land leaves the row alone rather than half-doing
    /// the close: the agent is mid-delete or its store refused, and a slot
    /// pointing at a deleted row is worse than a dormant pill.
    fn close_exited_slot_tab_row(&mut self, session_id: Option<&str>, tab_id: &TabId) -> bool {
        let Some(session_id) = session_id else {
            return false;
        };
        match self.promote_next_tab_into_slot(SessionIdRef::new(session_id), tab_id.as_ref_id()) {
            Ok(_) => {
                // The row is gone, so nothing will read this tab's verdict
                // again; `remove_agent_tab_row` clears it on the other path.
                self.clear_tab_run_failure(tab_id.as_ref_id());
                true
            }
            Err(err) => {
                crate::logger::warn(&format!(
                    "the cleanly exited tab \"{tab_id}\" could not hand its slot to a sibling, \
                     so its row stays: {err}"
                ));
                false
            }
        }
    }

    /// The grace an individual delete or close gives a child to exit before the
    /// background reaper force-kills it, from the engine-wide
    /// `shutdown_timeout_seconds`, since the shared handlers cannot tell one
    /// surface from another. It bounds force-kill latency and blocks no UI.
    pub(crate) fn individual_close_grace(&self) -> std::time::Duration {
        crate::config::shutdown_grace(self.config.shutdown_timeout_seconds)
    }

    /// Tear down one tab's live provider as a deliberate, user-initiated kill
    /// and report what happened. The single-source teardown decision every
    /// surface's kill path shares.
    ///
    /// Behavior, in order:
    /// - No live provider for `tab_id` gives `killed: false` and changes
    ///   nothing, so a double-tap or a kill racing a natural exit is a no-op.
    /// - Otherwise `clear_tab_runtime` drops the provider, `SIGKILLing` it through
    ///   `PtyClient::drop`, and clears every runtime map keyed by the tab, the
    ///   in-flight `AgentLaunch` key included.
    /// - The agent detaches only when this was its last live tab
    ///   (`any_tab_active` is in-flight-aware). On detach the session is marked
    ///   `Detached` and `desired_running` is cleared, or the startup auto-reopen
    ///   pass would relaunch the agent the user just killed. A surviving sibling
    ///   leaves `desired_running` untouched.
    ///
    /// Distinct from `prune_exited_ptys`, which handles natural exits and keeps
    /// `desired_running` set on a crash so auto-reopen can bring the agent back.
    pub fn kill_tab_runtime(&mut self, tab_id: &str) -> KillTabRuntimeOutcome {
        let session_id = self.owning_session_for_tab(tab_id);
        // Transport-facing (a wire command's path segment): named here, at the
        // door, before it touches any tab-keyed map.
        let tab_id = TabIdRef::new(tab_id);
        // A tab waiting for a working-copy recreate to start it again has no
        // process here, but stopping it is a real stop: it stays stopped.
        let restart_stopped = self.stop_tab_restart(tab_id);
        if !self.providers.contains_key(tab_id) && !restart_stopped {
            return KillTabRuntimeOutcome {
                killed: false,
                session_id,
                detached: false,
            };
        }
        self.clear_tab_runtime(tab_id);
        let detached = match &session_id {
            Some(sid) if !self.any_tab_active(sid) => {
                if self.mark_session_status(sid, SessionStatus::Detached) {
                    self.update_pr_sync_sessions();
                }
                self.mark_session_desired_running(sid, crate::model::DesiredRunning::Stopped);
                true
            }
            _ => false,
        };
        KillTabRuntimeOutcome {
            killed: true,
            session_id,
            detached,
        }
    }

    /// SIGTERM a companion terminal and move it into the terminating set for a
    /// non-blocking background reap, instead of dropping it from the map (which
    /// would hard-SIGKILL via `PtyClient::drop`). Returns the terminal's label,
    /// or `None` if it was not found.
    pub fn begin_close_companion_terminal(&mut self, terminal_id: &str) -> Option<String> {
        let (label, targets) = self.move_companion_terminal_to_terminating(terminal_id)?;
        targets.terminate();
        Some(label)
    }

    /// Move a companion terminal into the terminating set WITHOUT signalling
    /// it, handing back the groups to signal. The worktree-removal delete uses
    /// this so it can look at what runs in the terminal's session before
    /// anything is asked to exit.
    pub(crate) fn move_companion_terminal_to_terminating(
        &mut self,
        terminal_id: &str,
    ) -> Option<(String, crate::pty::SignalTargets)> {
        let term = self.companion_terminals.remove(terminal_id)?;
        self.clear_terminal_runtime(terminal_id);
        let label = term.label.clone();
        let owner = match term.owner.as_ref() {
            crate::model::TerminalOwnerRef::Session(session_id) => Some(TerminatingOwner {
                session_id: session_id.to_string(),
                provider: None,
            }),
            crate::model::TerminalOwnerRef::Project(_)
            | crate::model::TerminalOwnerRef::Standalone => None,
        };
        let targets = term.client.signal_targets();
        let deadline = Instant::now() + self.individual_close_grace();
        self.terminating_ptys.push(TerminatingPty {
            client: term.client,
            deadline,
            kind: PrunedPtyKind::Terminal,
            id: terminal_id.to_string(),
            label: label.clone(),
            owner,
            gone: PtyGoneNotice::default(),
        });
        Some((label, targets))
    }

    /// SIGTERM an agent provider and move it into the terminating set for a
    /// background reap. `label` is kept for the reap log; `owner` records whose
    /// it was, for every later question about it. Returns `false` when the tab
    /// had no live provider.
    ///
    /// Takes a tab id, never a session id: `providers` is tab-keyed and
    /// `close_tab` passes an extra tab's id through here.
    pub(crate) fn begin_close_provider(
        &mut self,
        tab_id: &TabIdRef,
        label: String,
        owner: Option<TerminatingOwner>,
    ) -> bool {
        match self.move_provider_to_terminating(tab_id, label, owner) {
            Some(targets) => {
                targets.terminate();
                true
            }
            None => false,
        }
    }

    /// [`Self::begin_close_provider`] without the signal, which is handed back
    /// instead. See [`Self::move_companion_terminal_to_terminating`].
    pub(crate) fn move_provider_to_terminating(
        &mut self,
        tab_id: &TabIdRef,
        label: String,
        owner: Option<TerminatingOwner>,
    ) -> Option<crate::pty::SignalTargets> {
        let client = self.providers.remove(tab_id)?;
        let targets = client.signal_targets();
        let deadline = Instant::now() + self.individual_close_grace();
        self.terminating_ptys.push(TerminatingPty {
            client,
            deadline,
            kind: PrunedPtyKind::Agent,
            id: tab_id.as_str().to_string(),
            label,
            owner,
            gone: PtyGoneNotice::default(),
        });
        Some(targets)
    }

    /// The owner record for one of `session_id`'s tabs, read NOW, while the
    /// tab's row and the session's slot pointer still say which provider it
    /// runs.
    pub(crate) fn terminating_owner_for_tab(
        &self,
        session_id: &str,
        tab_id: &TabIdRef,
    ) -> TerminatingOwner {
        TerminatingOwner {
            session_id: session_id.to_string(),
            provider: self
                .session_by_id(session_id)
                .map(|session| self.tab_running_provider(session, tab_id)),
        }
    }

    /// The tabs of one agent that have a live provider process RIGHT NOW.
    ///
    /// The one oracle for "is there anything to detach", asked by the engine's
    /// own teardown, by the terminal UI's palette gate, and (through
    /// `SessionView::detachable`) by the browser's menu gate, so the three
    /// cannot answer differently for the same agent.
    ///
    /// Deliberately narrower than [`Engine::any_tab_active`], which is in-flight
    /// aware: a tab whose launch has not produced a PTY yet has no process to
    /// ask anything of, so a detach would report success over something that
    /// never came up. Detach asks a live process to go, and nothing else.
    pub fn live_tab_ids(&self, session_id: &str) -> Vec<TabId> {
        self.tab_ids_for_session(session_id)
            .into_iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .collect()
    }

    /// Every pty in the workspace with a process behind it right now: each live
    /// provider tab, the first tab and extra tabs alike, and each terminal
    /// whatever owns it. Sorted, so a caller announcing one fact per pty
    /// announces them in a stable order.
    ///
    /// Read straight from the two maps a process lives in, so a dormant tab (a
    /// row with no process) is never in it, and neither is a launch that has not
    /// produced its pty yet.
    pub(crate) fn running_pty_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .providers
            .keys()
            .map(|id| id.as_str().to_string())
            .chain(self.companion_terminals.keys().cloned())
            .collect();
        ids.sort();
        ids
    }

    /// How many of an agent's tabs are running. The confirmation copy's count.
    pub fn live_tab_count(&self, session_id: &str) -> usize {
        self.live_tab_ids(session_id).len()
    }

    /// Whether this agent has anything to detach. See [`Engine::live_tab_ids`].
    pub fn is_detachable(&self, session_id: &str) -> bool {
        !self.live_tab_ids(session_id).is_empty()
    }

    /// Ask one agent to shut down from outside its own app, leaving it in the
    /// list as `Detached` so it can be resumed later. The engine half of the web
    /// row menu's "Detach agent" and the TUI palette's `detach-agent`, so both
    /// surfaces get the same behavior and the same words.
    ///
    /// Deliberately the polite path rather than [`Engine::kill_tab_runtime`]'s
    /// SIGKILL-on-drop: every live tab is `SIGTERMed` and moved into the
    /// terminating set, and the background reaper force-kills whatever is left
    /// once [`Engine::individual_close_grace`] has elapsed.
    ///
    /// The row says `Detached` immediately rather than when the child is
    /// actually reaped: the providers are already out of the engine, so the
    /// alternative is a row that claims to be Active with nothing behind it for
    /// up to the whole grace period. `desired_running` is cleared for the same
    /// reason `kill_tab_runtime` clears it, or the startup auto-reopen pass
    /// would relaunch the agent the user just asked to stop.
    ///
    /// The eventual outcome rides [`ReapedTerminations::detach_finals`], keyed
    /// to the busy this returns, so the spinner is retired by what actually
    /// happened rather than by a timer.
    pub fn begin_detach_session(&mut self, session_id: &str) -> DetachSessionOutcome {
        let Some(label) = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(super::super::model::AgentSession::display_label)
        else {
            return DetachSessionOutcome::UnknownSession;
        };
        // Tabs a working-copy recreate is restarting are dormant while their
        // old processes shut down, so they are not live here, but stopping the
        // agent is a stop of them too: they stay stopped, and the wait covers
        // their old processes.
        let restarting = self.stop_agent_restarts(
            session_id,
            crate::engine::lifecycle::RestartsStop::AgentStopped,
        );
        let live_tabs = self.live_tab_ids(session_id);
        if live_tabs.is_empty() && restarting.is_empty() {
            return DetachSessionOutcome::NotRunning { label };
        }

        let grace_seconds = self.individual_close_grace().as_secs();
        let pending_ids = live_tabs
            .iter()
            .map(|id| id.as_str().to_string())
            .chain(restarting)
            .collect::<std::collections::HashSet<String>>();
        for id in &live_tabs {
            let owner = self.terminating_owner_for_tab(session_id, id.as_ref_id());
            self.begin_close_provider(id, label.clone(), Some(owner));
            // `begin_close_provider` only drops `providers`; the rest of the
            // tab-keyed runtime (attention, progress, the in-flight launch key)
            // goes through the shared teardown, which finds `providers` already
            // empty and treats that as the no-op it is.
            self.clear_tab_runtime(id.as_ref_id());
        }
        if self.mark_session_status(session_id, SessionStatus::Detached) {
            self.update_pr_sync_sessions();
        }
        self.mark_session_desired_running(session_id, crate::model::DesiredRunning::Stopped);

        let key = detach_status_key(session_id);
        // Registered as live work, so the wait is never mistaken for an
        // abandoned spinner however long the child takes to go.
        self.live_status_keys.register(&key);
        self.pending_detachments.push(PendingDetach {
            session_id: session_id.to_string(),
            label: label.clone(),
            pending_ids,
            forced: false,
            grace_seconds,
            scope: self.current_origin.clone(),
        });
        let busy = detach_busy_message(&label);
        DetachSessionOutcome::Started {
            label,
            key,
            grace_seconds,
            busy,
        }
    }

    /// End every one of an agent's provider processes AT ONCE and leave it
    /// Detached: the panic button's path, with no grace and nothing to wait for.
    ///
    /// The deliberate opposite of [`Engine::begin_detach_session`]. Somebody
    /// reaching for "Force stop" in the Task Manager wants the machine quiet now, so a polite
    /// wait per agent is the opposite of what they asked for. `clear_tab_runtime`
    /// drops each provider, which SIGKILLs it.
    ///
    /// A polite detach already in flight for this agent is overtaken rather than
    /// left running: its terminating PTYs are killed immediately and its pending
    /// outcome is withdrawn, so the returned `clear_key` is the spinner the
    /// caller must retire. Without that the panic button would leave a spinner
    /// promising a wait that is already over.
    pub(crate) fn force_detach_session(&mut self, session_id: &str) -> ForceDetachOutcome {
        let Some(label) = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .map(super::super::model::AgentSession::display_label)
        else {
            return ForceDetachOutcome::UnknownSession;
        };
        let tabs = self.tab_ids_for_session(session_id);
        let stopped = tabs
            .iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .count();
        // Clear every tab's runtime, live or not, so no stale entry leaks.
        for id in &tabs {
            self.clear_tab_runtime(id.as_ref_id());
        }

        // Overtake an in-flight polite detach of the same agent.
        let mut clear_key = None;
        let tab_ids: std::collections::HashSet<String> =
            tabs.iter().map(|id| id.as_str().to_string()).collect();
        let mut overtaken = 0usize;
        let now = Instant::now();
        for entry in &mut self.terminating_ptys {
            if entry.kind == PrunedPtyKind::Agent && tab_ids.contains(&entry.id) {
                entry.client.force_terminate();
                overtaken += 1;
                // Left for the reaper, due now, rather than dropped here: the
                // reaper is the one place a terminating PTY leaves, so a
                // worktree removal waiting on this entry is still dispatched,
                // exactly once, instead of being lost with it.
                entry.deadline = now;
            }
        }
        self.pending_detachments.retain(|detach| {
            let mine = detach.session_id == session_id;
            if mine {
                clear_key = Some(detach_status_key(&detach.session_id));
            }
            !mine
        });
        // A recreate restarting this agent's tabs must not start them again
        // once they are gone: the stop is the newer request. Its spinner is
        // still answered, by the reaper's pass over the entries killed above.
        self.stop_agent_restarts(
            session_id,
            crate::engine::lifecycle::RestartsStop::AgentStopped,
        );

        if stopped == 0 && overtaken == 0 {
            return ForceDetachOutcome::NotRunning { label };
        }
        if self.mark_session_status(session_id, SessionStatus::Detached) {
            self.update_pr_sync_sessions();
        }
        self.mark_session_desired_running(session_id, crate::model::DesiredRunning::Stopped);
        ForceDetachOutcome::Stopped {
            label,
            // The overtaken tabs were already out of `providers` when this ran,
            // so they are counted here or they vanish from the tally.
            stopped: stopped + overtaken,
            clear_key,
        }
    }

    /// SIGTERM every companion terminal belonging to a session and move them all
    /// into the terminating set (used when the owning agent is deleted).
    ///
    /// A standalone terminal is deliberately not in scope, and the omission is a
    /// decision rather than something to tidy up later: it belongs to no agent,
    /// and nothing closes it automatically. The rule lives on
    /// `TerminalOwner::closed_by_session_delete`, whose exhaustive match
    /// enforces it.
    pub(crate) fn begin_close_session_terminals(&mut self, session_id: &str) {
        let ids: Vec<String> = self
            .companion_terminals
            .iter()
            .filter(|(_, t)| t.owner.closed_by_session_delete(session_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.begin_close_companion_terminal(&id);
        }
    }

    /// SIGTERM every project terminal belonging to a project and move them all
    /// into the terminating set (used when the project is removed).
    ///
    /// A standalone terminal is deliberately not in scope, and the omission is a
    /// decision rather than something to tidy up later: it belongs to no
    /// project, and nothing closes it automatically. The rule lives on
    /// `TerminalOwner::closed_by_project_removal`, whose exhaustive match
    /// enforces it.
    pub(crate) fn begin_close_project_terminals(&mut self, project_id: &str) {
        let ids: Vec<String> = self
            .companion_terminals
            .iter()
            .filter(|(_, t)| t.owner.closed_by_project_removal(project_id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.begin_close_companion_terminal(&id);
        }
    }

    /// Drop every terminating PTY that has exited, and force-kill (then drop) any
    /// whose grace deadline has passed. Called once per engine tick on both
    /// surfaces (alongside `prune_exited_ptys`). Returns the deferred worktree
    /// removals for any reaped agents so the caller can dispatch them, plus the
    /// keyed finals of any detach request whose last tab has now gone; logs each
    /// reap at debug. A no-op when nothing is terminating.
    pub fn reap_terminating_ptys(&mut self) -> ReapedTerminations {
        if self.terminating_ptys.is_empty() {
            return ReapedTerminations::default();
        }
        let now = Instant::now();
        let mut dispatch = Vec::new();
        let mut reaped_ids = Vec::new();
        // The ids that had to be SIGKILLed, which is the only thing that tells a
        // detach's two outcome sentences apart.
        let mut forced_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut remaining = Vec::with_capacity(self.terminating_ptys.len());
        for mut entry in std::mem::take(&mut self.terminating_ptys) {
            let exited = entry.client.is_exited() || entry.client.try_wait().is_some();
            if exited {
                crate::logger::debug(&format!(
                    "reaped terminating {:?} {} (\"{}\") after a clean exit",
                    entry.kind, entry.id, entry.label
                ));
            } else if now >= entry.deadline {
                entry.client.force_terminate();
                forced_ids.insert(entry.id.clone());
                crate::logger::debug(&format!(
                    "force-killed terminating {:?} {} (\"{}\") after the grace period elapsed",
                    entry.kind, entry.id, entry.label
                ));
            } else {
                remaining.push(entry);
                continue;
            }
            // Reaped: drop the client (its `Drop` SIGKILL is a benign no-op
            // now, already gone), which fires the entry's gone signal. Removals
            // are resolved below once every PTY they wait for has reaped.
            reaped_ids.push(entry.id.clone());
            if let Some(session) = entry.client.process_session() {
                log_session_survivors_after_close(session, &entry.label.clone());
            }
        }
        self.terminating_ptys = remaining;

        // Group barrier: a multi-tab delete defers its worktree removal until the
        // LAST of the session's tab PTYs has reaped. Drop reaped ids from every
        // pending group; a group whose set is now empty dispatches its removal
        // exactly once.
        if !self.pending_group_removals.is_empty() {
            for id in &reaped_ids {
                for group in &mut self.pending_group_removals {
                    group.pending_ids.remove(id);
                }
            }
            let mut still_pending = Vec::new();
            for group in std::mem::take(&mut self.pending_group_removals) {
                if group.pending_ids.is_empty() {
                    dispatch.push(group.removal);
                } else {
                    still_pending.push(group);
                }
            }
            self.pending_group_removals = still_pending;
        }

        // A folder dux created for a deleted standalone agent is deleted once
        // the last of that agent's processes is gone.
        self.release_folder_removals(&reaped_ids);

        // Restart barrier: the tabs a recreate restarts start again only once
        // the last of their old processes is gone, which
        // `sweep_recreate_restarts` checks right after this pass.
        for id in &reaped_ids {
            for restart in &mut self.pending_tab_restarts {
                if restart.pending_ids.remove(id) && forced_ids.contains(id) {
                    restart.forced = true;
                }
            }
        }

        // Detach barrier: one request covers every tab the agent had, so its
        // outcome waits for the LAST of them and a force-close anywhere in the
        // agent makes the whole outcome forced.
        let mut detach_finals = Vec::new();
        if !self.pending_detachments.is_empty() {
            for id in &reaped_ids {
                for detach in &mut self.pending_detachments {
                    if detach.pending_ids.remove(id) && forced_ids.contains(id) {
                        detach.forced = true;
                    }
                }
            }
            let mut still_pending = Vec::new();
            for detach in std::mem::take(&mut self.pending_detachments) {
                if !detach.pending_ids.is_empty() {
                    still_pending.push(detach);
                    continue;
                }
                // The agent may have moved on while the child was being waited
                // out: deleted, or relaunched by somebody who did not want to
                // wait. Saying "it is now detached" about an agent that is
                // running again, or gone, is a lie the screen contradicts. The
                // spinner still has to come down, so the outcome is a clear with
                // no sentence rather than no outcome at all.
                let still_detached = self
                    .sessions
                    .iter()
                    .find(|s| s.id == detach.session_id)
                    .is_some_and(|s| s.status == SessionStatus::Detached);
                let outcome = if still_detached {
                    if detach.forced {
                        detach_forced_final(&detach.label, detach.grace_seconds)
                    } else {
                        detach_clean_final(&detach.label)
                    }
                } else {
                    crate::engine::Final::clear()
                };
                detach_finals.push(
                    crate::engine::ResolvedFinal::new(
                        detach_status_key(&detach.session_id),
                        outcome,
                    )
                    .with_scope(detach.scope.clone()),
                );
            }
            self.pending_detachments = still_pending;
        }

        ReapedTerminations {
            removals: dispatch,
            detach_finals,
        }
    }

    /// Boot-time normalization of persisted session statuses: nothing is running
    /// yet, so a session whose worktree still exists is `Detached` and one whose
    /// worktree vanished is `Exited`, persisted through `mark_session_status`.
    /// Auto-reopens nothing.
    pub fn normalize_restored_sessions(&mut self) {
        let ids: Vec<(String, bool)> = self
            .sessions
            .iter()
            .map(|s| (s.id.clone(), std::path::Path::new(s.directory()).exists()))
            .collect();
        let mut moved = false;
        for (id, exists) in ids {
            let status = if exists {
                SessionStatus::Detached
            } else {
                SessionStatus::Exited
            };
            moved |= self.mark_session_status(&id, status);
        }
        // ONCE, after the whole workspace has been normalized. A rebuild per
        // agent would read the pull-request table once per agent at every boot.
        if moved {
            self.update_pr_sync_sessions();
        }
        // Classify every restored agent's directory off-thread now. An unprobed
        // folder reads as Indeterminate, which fails closed for mutations and
        // for the upload directory's gitignore seed, so waiting for the changes
        // panel to open would leave a file dropped before then unseeded in a
        // folder git can see. A managed working copy that went away while dux
        // was not running is noticed by the same sweep.
        self.probe_agent_directories();
        // What earlier runs started and may still be running, kept across a
        // restart so a removal can still end it (or keep a folder for it).
        self.process_registry
            .attach_store(&self.paths.sessions_db_path);
        // A deleted agent's startup command that will not stop is said out
        // loud on both surfaces.
        let tx = self.worker_tx.clone();
        self.process_registry.on_startup_stop_failure(
            self.individual_close_grace(),
            move |sentence| {
                let _ = tx.send(crate::worker::WorkerEvent::PollerStatus(
                    crate::engine::StatusUpdate::warning(sentence),
                ));
            },
        );
        // A worktree removal the last run accepted and never finished.
        self.resume_pending_worktree_removals();
        // A folder dux created that the last run was to delete with its
        // agent and never did.
        self.resume_pending_folder_removals();
        self.reconcile_missing_providers();
    }

    /// Classify the directory every agent lives in, one off-thread probe each.
    ///
    /// Cheap for a managed working copy (one stat, because dux created it and
    /// it is a repository by construction) and a few git subprocesses for a
    /// standalone folder, which is why this runs for the whole workspace rather
    /// than waiting for a panel to open on one agent. Each managed agent's
    /// repository is read from its checkout's `origin` at the same time.
    pub(crate) fn probe_agent_directories(&mut self) {
        let ids: Vec<String> = self.sessions.iter().map(|s| s.id.clone()).collect();
        for id in ids {
            self.spawn_folder_repo_probe(&id);
            self.spawn_checkout_repository_read(&id);
        }
    }

    /// The sessions eligible for a startup auto-reopen relaunch, the core-owned
    /// eligibility rule every surface applies. A session qualifies only when
    /// every condition holds:
    ///
    /// - the global `ui.auto_reopen_agents` switch is on,
    /// - the session recorded reopen intent (`desired_running`: it was still
    ///   running when dux last exited),
    /// - the per-agent `auto_reopen_enabled` opt-in is on,
    /// - the directory it runs in still exists on disk,
    /// - for a managed agent, its project has not opted out
    ///   (`project_allows_auto_reopen`), and
    /// - its provider can resume a conversation (`supports_session_resume`;
    ///   reopening one that starts from scratch would silently discard the
    ///   conversation the intent was about).
    ///
    /// The project consult is a structural switch on the workspace, not a lookup
    /// that happens to miss. `project_allows_auto_reopen` fails open on an
    /// unknown project, so a standalone agent passed through it would sail past
    /// a question nobody answered for it; here the question is not asked at all.
    ///
    /// Only the decision lives here; each surface keeps its own launch dispatch.
    pub fn auto_reopen_candidates(&self) -> Vec<AgentSession> {
        if !self.config.ui.auto_reopen_agents {
            return Vec::new();
        }
        self.sessions
            .iter()
            .filter(|session| {
                let owner_allows = match &session.workspace {
                    crate::model::AgentWorkspace::Managed(managed) => {
                        self.project_allows_auto_reopen(&managed.project_id)
                    }
                    // No project, so nothing to consult and nobody to veto.
                    crate::model::AgentWorkspace::Folder(_) => true,
                };
                session.desired_running
                    && session.auto_reopen_enabled
                    && std::path::Path::new(session.directory()).exists()
                    && owner_allows
                    && crate::config::provider_config(&self.config, &session.provider)
                        .supports_session_resume()
            })
            .cloned()
            .collect()
    }

    /// Gracefully wind down every running PTY for server shutdown: SIGTERM each
    /// child so agents save state for a later resume, wait up to `grace`, and
    /// mark agent sessions Detached. `desired_running` is left untouched,
    /// because a server shutdown is not the user stopping the agent. Any child
    /// still alive when `grace` elapses is `SIGKILLed` on the spot so the logged
    /// result is truthful. Returns a [`ShutdownReport`] so callers can echo the
    /// logged lines onto their own surface. A grace of `0` force-kills
    /// immediately, and with nothing running this is a silent no-op.
    pub fn shutdown_ptys(&mut self, grace: std::time::Duration) -> ShutdownReport {
        self.shutdown_ptys_interruptible(grace, None)
    }

    /// Ends the grace wait early when `abort` is set. Surviving children are
    /// force-killed with the same tally semantics as a deadline timeout.
    pub fn shutdown_ptys_interruptible(
        &mut self,
        grace: std::time::Duration,
        abort: Option<&AtomicBool>,
    ) -> ShutdownReport {
        self.shutdown_ptys_waiting(grace, abort, || {})
    }

    /// [`Self::shutdown_ptys_interruptible`], handing `on_wait` a turn on every
    /// pass of the grace wait, on the waiting thread. The flip's status screen
    /// lives on that thread, so this is where it reads keys (a second Ctrl-c
    /// sets `abort`) and redraws after a resize while the children stop.
    pub fn shutdown_ptys_waiting(
        &mut self,
        grace: std::time::Duration,
        abort: Option<&AtomicBool>,
        mut on_wait: impl FnMut(),
    ) -> ShutdownReport {
        self.stop_clones();
        let totals = ShutdownTotals {
            agents: self.providers.len(),
            terminals: self.companion_terminals.len(),
        };
        if totals.is_empty() {
            self.finish_pending_worktree_removals(abort);
            return totals.report(ShutdownTally::default(), Duration::ZERO);
        }

        crate::logger::info(&format_shutdown_start(
            totals.agents,
            totals.terminals,
            grace,
        ));
        self.terminate_shutdown_ptys();

        let start = Instant::now();
        self.wait_for_shutdown_ptys(start, grace, abort, &mut on_wait);
        let tally = self.force_shutdown_survivors();
        let report = totals.report(tally, start.elapsed());
        // After the report's clock stops: the report times how long the
        // children took to stop, and this is bookkeeping about what they left.
        self.record_shutdown_survivors();
        crate::logger::info(&format_shutdown_result(&report));
        self.detach_shutdown_sessions();
        // A deleted agent's worktree removal waits for the agent's processes,
        // which can still be in their grace when the quit comes in. Finished
        // here so a clean quit leaves nothing half done.
        self.finish_pending_worktree_removals(abort);

        report
    }

    fn terminate_shutdown_ptys(&self) {
        for client in self.providers.values() {
            client.terminate();
        }
        for terminal in self.companion_terminals.values() {
            terminal.client.terminate();
        }
    }

    fn wait_for_shutdown_ptys(
        &mut self,
        start: Instant,
        grace: Duration,
        abort: Option<&AtomicBool>,
        on_wait: &mut dyn FnMut(),
    ) {
        let deadline = start + grace;
        if grace.is_zero() || shutdown_aborted(abort) {
            return;
        }

        loop {
            if self.all_shutdown_ptys_exited()
                || Instant::now() >= deadline
                || shutdown_aborted(abort)
            {
                break;
            }
            on_wait();
            if shutdown_aborted(abort) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn all_shutdown_ptys_exited(&mut self) -> bool {
        let agents_exited = self.providers.values_mut().all(pty_has_exited);
        let terminals_exited = self
            .companion_terminals
            .values_mut()
            .all(|terminal| pty_has_exited(&mut terminal.client));
        agents_exited && terminals_exited
    }

    fn force_shutdown_survivors(&mut self) -> ShutdownTally {
        let agents_exited = force_survivors_and_count_exited(self.providers.values_mut());
        let terminals_exited = force_survivors_and_count_exited(
            self.companion_terminals
                .values_mut()
                .map(|terminal| &mut terminal.client),
        );
        ShutdownTally {
            agents_exited,
            terminals_exited,
        }
    }

    /// Record, before the quit finishes, what every stopped child left running
    /// in its session (a job-controlled server, say). The record is what the
    /// next start reads to know those processes are dux's; left to the
    /// clients' drop it could be lost, since a quitting process need not drop
    /// them. Bounded, so a wedged process table cannot hold the quit.
    fn record_shutdown_survivors(&mut self) {
        let clients = self.providers.values_mut().chain(
            self.companion_terminals
                .values_mut()
                .map(|terminal| &mut terminal.client),
        );
        for client in clients {
            // A child that outlived even the SIGKILL wait is not gone, and its
            // session's members are still found through it.
            if pty_has_exited(client) {
                client.fire_leader_exit_hook();
            }
        }
        self.process_registry
            .wait_for_all_recordings(SHUTDOWN_RECORD_WAIT);
        // Saved before the quit finishes: the writer thread does not outlive
        // the process.
        if !self.process_registry.flush(SHUTDOWN_RECORD_WAIT) {
            crate::logger::warn(
                "dux quit before it finished saving what its terminals and agents left running",
            );
        }
    }

    /// Resolve live tab IDs so sessions owned only by an extra tab are detached.
    fn detach_shutdown_sessions(&mut self) {
        let keys: Vec<TabId> = self.providers.keys().cloned().collect();
        let mut session_ids: Vec<String> = keys
            .iter()
            .filter_map(|id| self.owning_session_for_tab(id.as_str()))
            .collect();
        session_ids.sort();
        session_ids.dedup();
        let mut moved = false;
        for id in session_ids {
            moved |= self.mark_session_status(&id, SessionStatus::Detached);
        }
        // Once, for the same reason the boot normalization does it once.
        if moved {
            self.update_pr_sync_sessions();
        }
    }
}

/// What the recreate action needs, resolved once so the confirmation, the
/// palette gate, the row menu and the dispatch all read the same facts.
///
/// Its existence IS the gate: `None` means the action does not exist for this
/// agent, and both surfaces leave it out rather than offering a disabled one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecreateWorkingCopyInputs {
    pub session_id: String,
    pub agent_label: String,
    pub worktree_path: std::path::PathBuf,
    pub branch_name: String,
    /// The branch the agent was forked from, and the start point for a branch
    /// that is gone too.
    pub source_branch: String,
    /// Whether this agent's provider resumes its prior conversation in the same
    /// directory. The confirmation promises exactly that, so it has to be asked
    /// rather than assumed.
    pub conversation_resumes: bool,
    /// The tabs the confirmation's running-tab paragraph is written from: the
    /// tabs that are live, or the slot tab alone when none is. The CLIs answer
    /// a folder going differently, and the one that answers is the one that is
    /// running.
    pub running_tabs: crate::working_copy::RunningTabs,
    /// The providers of the tabs the confirmation offers to restart, one per
    /// tab in strip order: the running ones that cannot follow the folder and
    /// can pick their conversation back up. Empty means no checkbox.
    pub restart_offer: Vec<String>,
}

impl Engine {
    /// What recreating this agent's working copy would involve, or `None` when
    /// there is nothing to recreate.
    ///
    /// Offered only for a MANAGED agent whose directory is gone: a standalone
    /// agent's folder is the user's and dux never creates one, and an agent
    /// whose working copy is there has nothing to put back.
    ///
    /// A live tab is deliberately no bar. The checkout puts a directory back at
    /// the path the process is already in, and what the process makes of that is
    /// its own answer, which the confirmation and the final both say per
    /// provider.
    pub fn recreate_working_copy_inputs(
        &self,
        session_id: &str,
    ) -> Option<RecreateWorkingCopyInputs> {
        let session = self.sessions.iter().find(|s| s.id == session_id)?;
        let managed = session.workspace.as_managed()?;
        if !self.working_copy_missing(session_id) {
            return None;
        }
        Some(RecreateWorkingCopyInputs {
            session_id: session.id.clone(),
            agent_label: session.display_label(),
            worktree_path: std::path::PathBuf::from(&managed.worktree_path),
            branch_name: managed.branch_name.clone(),
            source_branch: managed.source_branch.clone(),
            conversation_resumes: self.provider_resumes(&session.provider),
            running_tabs: match self.recreate_running_tabs(session_id) {
                live if live.is_empty() => {
                    let mut slot = crate::working_copy::RunningTabs::default();
                    slot.push(
                        session.provider.as_str(),
                        &self.provider_command_file_name(&session.provider),
                        if self.provider_resumes(&session.provider) {
                            crate::working_copy::ConversationResume::Resumes
                        } else {
                            crate::working_copy::ConversationResume::StartsFresh
                        },
                    );
                    slot
                }
                live => live,
            },
            restart_offer: self
                .recreate_restart_targets(session_id)
                .into_iter()
                .map(|(_, provider)| provider.as_str().to_string())
                .collect(),
        })
    }

    /// The file name of the command `provider` runs, which names the CLI
    /// whatever the provider is called.
    fn provider_command_file_name(&self, provider: &crate::model::ProviderKind) -> String {
        crate::config::provider_config(&self.config, provider).command_file_name()
    }

    /// Whether `provider` picks its conversation back up in the same directory.
    fn provider_resumes(&self, provider: &crate::model::ProviderKind) -> bool {
        crate::config::provider_config(&self.config, provider).supports_session_resume()
    }

    /// The agent's live tabs, in strip order, sorted by what each does with a
    /// recreated working copy.
    pub(crate) fn recreate_running_tabs(
        &self,
        session_id: &str,
    ) -> crate::working_copy::RunningTabs {
        let mut running = crate::working_copy::RunningTabs::default();
        let Some(session) = self.session_by_id(session_id) else {
            return running;
        };
        for id in self.ordered_tab_ids_for_session(crate::ids::SessionIdRef::new(session_id)) {
            if self.tab_is_live(id.as_ref_id()) {
                let provider = self.tab_running_provider(session, id.as_ref_id());
                let runs = self.tab_provider_config(id.as_ref_id(), &provider);
                running.push(
                    provider.as_str(),
                    &runs.command_file_name(),
                    if runs.supports_session_resume() {
                        crate::working_copy::ConversationResume::Resumes
                    } else {
                        crate::working_copy::ConversationResume::StartsFresh
                    },
                );
            }
        }
        running
    }

    /// The tabs a recreate restarts when asked to, in strip order: those with a
    /// process running whose CLI cannot follow the folder and can pick its
    /// conversation back up. A launch still on its way has no process to stop.
    pub(crate) fn recreate_restart_targets(
        &self,
        session_id: &str,
    ) -> Vec<(TabId, crate::model::ProviderKind)> {
        let Some(session) = self.session_by_id(session_id) else {
            return Vec::new();
        };
        self.ordered_tab_ids_for_session(crate::ids::SessionIdRef::new(session_id))
            .into_iter()
            .filter(|id| self.providers.contains_key(id.as_ref_id()))
            .filter(|id| {
                let runs = self.tab_provider_config(
                    id.as_ref_id(),
                    &self.tab_running_provider(session, id.as_ref_id()),
                );
                crate::working_copy::RunningTabFate::of(
                    &runs.command_file_name(),
                    if runs.supports_session_resume() {
                        crate::working_copy::ConversationResume::Resumes
                    } else {
                        crate::working_copy::ConversationResume::StartsFresh
                    },
                ) == crate::working_copy::RunningTabFate::Restartable
            })
            .map(|id| {
                let provider = self.tab_relaunch_provider(session, id.as_ref_id());
                (id, provider)
            })
            .collect()
    }

    /// Put the agent's working copy back where it was, off the engine thread.
    ///
    /// Answers with the keyed busy to show, or a refusal sentence. A dormant tab
    /// stays dormant. A running tab is left running, which the final says out
    /// loud, unless `restart_tabs` is set: then, once the checkout has landed and
    /// only if it succeeded, the running tabs whose CLI cannot follow the folder
    /// and can pick its conversation back up are stopped politely and started
    /// again (see [`Engine::sweep_recreate_restarts`]).
    ///
    /// A second press while the first is still working is refused here rather
    /// than left to git: the verdict that gates the action only refreshes when
    /// the recreate finishes, so the row stays on screen for the whole of it.
    ///
    /// # Errors
    ///
    /// Returns the refusal sentence when a recreate is already running, the
    /// agent has no managed working copy that is gone, its project is no longer
    /// in dux, a removal holds the path, or the worker cannot be started.
    pub fn begin_recreate_working_copy(
        &mut self,
        session_id: &str,
        tabs: TabsAfterRecreate,
    ) -> anyhow::Result<crate::engine::EventReaction> {
        let in_flight = crate::engine::InFlightKey::RecreateWorkingCopy(session_id.to_string());
        let (inputs, repo_path) = self.recreate_sources(session_id, &in_flight)?;

        let RecreateWorkingCopyInputs {
            agent_label,
            worktree_path,
            branch_name,
            source_branch,
            ..
        } = inputs;
        // The recreate holds the path until its completion lands, so a delete
        // that begins meanwhile waits for it and then removes the recreated
        // copy; a path already being removed is not checked out again.
        if let Err(refused) = self.hold_path_for_in_flight(
            &in_flight,
            &worktree_path,
            crate::worktree_ops::WorktreeOpKind::RecreateWorkingCopy,
        ) {
            return Err(anyhow::anyhow!(
                refused.sentence("recreate the working copy").to_string()
            ));
        }
        let checkout_path = worktree_path.clone();
        let checkout_branch = branch_name.clone();
        // Every sentence the final promises is decided where the outcome lands,
        // not here: what a tab does with the recreated folder is a fact about
        // the processes running when the checkout finished, and the one the user
        // was warned about may have been stopped meanwhile.
        let op = crate::engine::status_op(crate::working_copy::recreate_busy_message(&agent_label))
            .resolve_in_handler(move |outcome: &crate::engine::RecreateOutcome| {
                recreate_final(outcome, &agent_label, &worktree_path, &branch_name)
            })
            .with_scope(self.current_origin.clone());
        let pending = self.begin_status_op(&op);
        let status_key = op.id().to_string();
        // Read in the same engine turn as the guard that reserved them, so these
        // are exactly the tabs reserved.
        let restart_targets =
            (tabs == TabsAfterRecreate::Restart).then(|| self.recreate_restart_targets(session_id));
        self.pending_recreate_ops.insert(
            session_id.to_string(),
            crate::engine::PendingRecreate {
                op,
                restart_targets,
            },
        );

        let completed_session = session_id.to_string();
        let panic_session = completed_session.clone();
        let spawned = self.spawn_background_worker(
            crate::engine::BackgroundWorkerSpec {
                label: "recreate-working-copy".to_string(),
                in_flight_key: Some(in_flight),
                // A panicking checkout still has to release the guard and answer
                // the spinner, which the ordinary failure arm does.
                panic_event: Some(Box::new(move |reason| {
                    crate::worker::WorkerEvent::WorkingCopyRecreated {
                        session_id: panic_session,
                        outcome: Err(reason),
                    }
                })),
            },
            move |tx| {
                let outcome = crate::working_copy::recreate_working_copy(
                    &repo_path,
                    &checkout_path,
                    &checkout_branch,
                    &source_branch,
                )
                .map_err(|err| format!("{err:#}"));
                let _ = tx.send(crate::worker::WorkerEvent::WorkingCopyRecreated {
                    session_id: completed_session,
                    outcome,
                });
            },
        );
        if spawned != crate::engine::BackgroundSpawn::Spawned {
            // Nothing will answer the busy that was just registered, so it is
            // abandoned here rather than left heartbeating forever.
            self.pending_recreate_ops.remove(session_id);
            self.abandon_status_op(&status_key);
            return Err(anyhow::anyhow!(
                "dux could not start the worker that recreates a working copy. Try again; if it \
                 keeps failing, restart dux."
            ));
        }
        Ok(crate::engine::EventReaction::Status(pending))
    }

    /// What a recreate checks the branch out from, or the refusal: a recreate
    /// is already running, the agent has no managed working copy that is gone,
    /// or its project is no longer in dux.
    fn recreate_sources(
        &self,
        session_id: &str,
        in_flight: &crate::engine::InFlightKey,
    ) -> anyhow::Result<(RecreateWorkingCopyInputs, std::path::PathBuf)> {
        if self.is_in_flight(in_flight) {
            return Err(anyhow::anyhow!(
                "dux is already recreating this agent's working copy. Wait for that to finish; \
                 the status line says how it ended."
            ));
        }
        let inputs = self
            .recreate_working_copy_inputs(session_id)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "There is no working copy to recreate for this agent: dux only recreates a \
                 working copy it manages, and only when its directory is gone."
                )
            })?;
        let project_id = self
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .and_then(|s| s.project_id())
            .unwrap_or_default()
            .to_string();
        let repo_path = self
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .map(|p| std::path::PathBuf::from(&p.path))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "The project agent \"{}\" belongs to is no longer in dux, so there is no \
                     repository to check its branch out from. Add the project back, or delete \
                     this agent.",
                    inputs.agent_label
                )
            })?;
        Ok((inputs, repo_path))
    }

    /// Answer a recreate whose checkout has landed: resolve its op, or, when
    /// the checkout succeeded and the confirmation asked for it, stop the tabs
    /// that cannot follow the folder and keep the op open until they start
    /// again.
    ///
    /// The stop is the polite one every detach uses (SIGTERM, the configured
    /// grace, then the reaper's force), and EVERY tab is stopped before any
    /// starts: a same-CLI sibling still running would make the first restart
    /// fresh rather than give it the conversation back.
    pub(crate) fn settle_recreate(
        &mut self,
        session_id: &str,
        pending: crate::engine::PendingRecreate,
        result: Result<crate::working_copy::RecreatedBranch, String>,
    ) -> crate::engine::EventReaction {
        let live = self.recreate_running_tabs(session_id);
        let crate::engine::PendingRecreate {
            op,
            restart_targets,
        } = pending;
        // Only the tabs reserved with the request are stopped. One that came up
        // since is running outside the reservation, where somebody may have
        // attached to it, so it is left alone and the final says so.
        let (Ok(branch), Some(reserved)) = (&result, restart_targets) else {
            return op
                .resolve(&crate::engine::RecreateOutcome {
                    result,
                    live,
                    restart: None,
                })
                .into_reaction();
        };
        let (tabs, came_up_later): (Vec<_>, Vec<_>) = self
            .recreate_restart_targets(session_id)
            .into_iter()
            .partition(|(id, _)| reserved.iter().any(|(reserved, _)| reserved == id));
        let names = |tabs: &[(TabId, crate::model::ProviderKind)]| -> Vec<String> {
            tabs.iter()
                .map(|(_, provider)| provider.as_str().to_string())
                .collect()
        };
        let exited: Vec<_> = reserved
            .into_iter()
            .filter(|(id, _)| !tabs.iter().any(|(live, _)| live == id))
            .collect();
        let report = crate::working_copy::TabRestartReport {
            came_up_later: names(&came_up_later),
            exited_during_checkout: names(&exited),
            ..Default::default()
        };
        if tabs.is_empty() {
            return op
                .resolve(&crate::engine::RecreateOutcome {
                    result: Ok(branch.clone()),
                    live,
                    restart: Some(report),
                })
                .into_reaction();
        }
        let label = self.session_by_id(session_id).map_or_else(
            || session_id.to_string(),
            super::super::model::AgentSession::display_label,
        );
        for (id, _) in &tabs {
            let owner = self.terminating_owner_for_tab(session_id, id.as_ref_id());
            self.begin_close_provider(id, label.clone(), Some(owner));
            // The rest of the tab-keyed runtime goes through the shared
            // teardown, which finds `providers` already empty.
            self.clear_tab_runtime(id.as_ref_id());
        }
        let providers: Vec<String> = tabs
            .iter()
            .map(|(_, provider)| provider.as_str().to_string())
            .collect();
        let busy = op.progress(crate::working_copy::recreate_restart_busy_message(
            &label, &providers,
        ));
        self.pending_tab_restarts.push(PendingTabRestart {
            session_id: session_id.to_string(),
            op,
            branch: branch.clone(),
            live,
            pending_ids: tabs.iter().map(|(id, _)| id.as_str().to_string()).collect(),
            tabs,
            forced: false,
            grace_seconds: self.individual_close_grace().as_secs(),
            stopped: std::collections::HashSet::new(),
            agent_deleted: false,
            report,
            dispatched: false,
            launching: std::collections::HashMap::new(),
            resuming: std::collections::HashMap::new(),
        });
        crate::engine::EventReaction::Status(busy)
    }

    /// Start again every tab a recreate stopped whose last old process has
    /// reaped, and resolve a recreate's op once every launch it started has
    /// come up or failed, and every resumed one is known to have continued its
    /// conversation or fallen back to a fresh one, with what happened to each.
    /// Called by both surfaces right after [`Engine::reap_terminating_ptys`],
    /// with the size their launches use.
    ///
    /// Each tab goes through the same resume decision every launch makes, in
    /// strip order: the first of a CLI gets its conversation back, and a second
    /// tab of the same CLI starts fresh, because the first is already launching
    /// by then. A tab closed, stopped, started by somebody else or refused
    /// meanwhile is not started, and the final says so.
    pub fn sweep_recreate_restarts(&mut self, pty_size: (u16, u16)) -> RecreateRestartSweep {
        let mut sweep = RecreateRestartSweep::default();
        let to_dispatch = |r: &PendingTabRestart| !r.dispatched && r.pending_ids.is_empty();
        let answered =
            |r: &PendingTabRestart| r.dispatched && r.launching.is_empty() && r.resuming.is_empty();
        if !self
            .pending_tab_restarts
            .iter()
            .any(|r| to_dispatch(r) || r.dispatched)
        {
            return sweep;
        }
        let restarts = std::mem::take(&mut self.pending_tab_restarts);
        let mut kept = Vec::with_capacity(restarts.len());
        for mut restart in restarts {
            if to_dispatch(&restart) {
                restart.dispatched = true;
                restart.report.forced_after_seconds =
                    restart.forced.then_some(restart.grace_seconds);
                self.dispatch_tab_restarts(&mut restart, pty_size, &mut sweep.launches);
            }
            self.settle_resumed_restarts(&mut restart);
            if answered(&restart) {
                sweep
                    .finals
                    .push(restart.op.resolve(&crate::engine::RecreateOutcome {
                        result: Ok(restart.branch),
                        live: restart.live,
                        restart: Some(restart.report),
                    }));
            } else {
                kept.push(restart);
            }
        }
        self.pending_tab_restarts = kept;
        sweep
    }

    /// Launch each of a restart's tabs again with the provider it was running,
    /// recording the launches now on their way and the tabs that could not be
    /// started at all.
    fn dispatch_tab_restarts(
        &mut self,
        restart: &mut PendingTabRestart,
        pty_size: (u16, u16),
        launches: &mut Vec<crate::engine::EventReaction>,
    ) {
        if restart.agent_deleted || self.session_by_id(&restart.session_id).is_none() {
            restart.report.agent_deleted = true;
            return;
        }
        for (id, provider) in &restart.tabs {
            let name = provider.as_str().to_string();
            if restart.stopped.contains(id) {
                restart.report.stopped.push(name);
                continue;
            }
            let started = (!self.tab_is_live(id.as_ref_id()))
                .then(|| self.restart_tab_launch_request(id, provider, pty_size))
                .flatten();
            let Some((request, resume)) = started else {
                restart.report.not_restarted.push(name);
                continue;
            };
            // What actually starts: a provider no longer configured resolves
            // to the fallback.
            let name = request.provider.as_str().to_string();
            // The conversation belongs to the provider the tab was running,
            // which a provider change waiting for the next launch does not
            // move. Pinned before the next sibling's resume decision reads it.
            self.pin_running_provider(&restart.session_id, id, &request.provider);
            let reaction = match self.apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            }) {
                Ok(reaction) => reaction,
                Err(err) => crate::engine::EventReaction::Status(
                    crate::engine::StatusUpdate::error(format!("{err:#}")),
                ),
            };
            let did_launch = matches!(
                &reaction,
                crate::engine::EventReaction::DispatchAgentLaunchView(view) if view.launched
            );
            launches.push(reaction);
            if did_launch {
                restart.launching.insert(
                    id.clone(),
                    RestartLaunch {
                        provider: name,
                        resume,
                        fell_back: false,
                    },
                );
            } else {
                self.running_provider_pins.remove(id.as_ref_id());
                restart.report.not_restarted.push(name);
            }
        }
    }

    /// Settle each of a restart's resumed tabs whose resume the fallback can no
    /// longer undo. A resume that exits saying nothing, or hangs with no
    /// output, is relaunched fresh by [`Engine::sweep_resume_fallbacks`], which
    /// tells the restart through [`Engine::note_restart_resume_fell_back`]; one
    /// that has put readable text on screen never is, so that text is what says
    /// the conversation continued.
    fn settle_resumed_restarts(&mut self, restart: &mut PendingTabRestart) {
        let resuming: Vec<TabId> = restart.resuming.keys().cloned().collect();
        for id in resuming {
            let tab = id.as_ref_id();
            let outcome = match self.providers.get(tab) {
                Some(client) if client.has_readable_output() => {
                    if client.is_exited() {
                        Some(ResumedRestart::Ended)
                    } else {
                        Some(ResumedRestart::Continued)
                    }
                }
                Some(_) => None,
                // Gone without the fallback relaunching it: somebody stopped
                // or closed it.
                None => Some(ResumedRestart::Stopped),
            };
            let Some(outcome) = outcome else { continue };
            let Some(provider) = restart.resuming.remove(tab) else {
                continue;
            };
            match outcome {
                ResumedRestart::Continued => restart.report.continued.push(provider),
                ResumedRestart::Ended => restart.report.ended.push(provider),
                ResumedRestart::Stopped => restart.report.stopped.push(provider),
            }
        }
    }

    /// The resume fallback relaunched `tab_id` fresh: a restart waiting on its
    /// resume now waits on that fresh launch instead, and says it fell back.
    pub(crate) fn note_restart_resume_fell_back(
        &mut self,
        tab_id: &TabIdRef,
        fresh_launch: FreshLaunch,
    ) {
        let Some(restart) = self
            .pending_tab_restarts
            .iter_mut()
            .find(|restart| restart.resuming.contains_key(tab_id))
        else {
            return;
        };
        let Some(provider) = restart.resuming.remove(tab_id) else {
            return;
        };
        if fresh_launch == FreshLaunch::Started {
            restart.launching.insert(
                tab_id.to_owned(),
                RestartLaunch {
                    provider,
                    resume: false,
                    fell_back: true,
                },
            );
        } else {
            restart.report.failed.push((
                provider,
                "its conversation could not be picked back up, and dux could not start it fresh"
                    .to_string(),
            ));
        }
    }

    /// Pin `provider` as what `tab_id` runs when it differs from what the tab
    /// is set to launch next, the way a provider change made while the tab
    /// runs pins it.
    fn pin_running_provider(
        &mut self,
        session_id: &str,
        tab_id: &TabId,
        provider: &crate::model::ProviderKind,
    ) {
        let Some(session) = self.session_by_id(session_id) else {
            return;
        };
        let configured = if self.is_slot_tab(session, tab_id.as_ref_id()) {
            session.provider.clone()
        } else {
            match self.agent_tabs.get(tab_id.as_ref_id()) {
                Some(tab) => tab.provider.clone(),
                None => return,
            }
        };
        if &configured != provider {
            self.running_provider_pins
                .insert(tab_id.clone(), provider.clone());
        }
    }

    /// Record the answer of a launch a recreate restart dispatched: up, or
    /// failed with `error`. Any other launch is none of its business. A launch
    /// that came up resuming is not settled yet: it waits in `resuming` until
    /// the resume fallback has had its say.
    pub(crate) fn note_restart_launch_answer(&mut self, tab_id: &TabIdRef, error: Option<&str>) {
        let resuming = self.resume_fallback_candidates.contains_key(tab_id);
        let Some(restart) = self
            .pending_tab_restarts
            .iter_mut()
            .find(|restart| restart.launching.contains_key(tab_id))
        else {
            return;
        };
        let Some(launch) = restart.launching.remove(tab_id) else {
            return;
        };
        match error {
            Some(error) => {
                restart
                    .report
                    .failed
                    .push((launch.provider, error.to_string()));
                // The tab is dormant again, so it says what it launches next.
                self.running_provider_pins.remove(tab_id);
            }
            None if !self.providers.contains_key(tab_id) => {
                restart.report.not_restarted.push(launch.provider);
            }
            None if launch.fell_back => restart.report.fell_back.push(launch.provider),
            None if launch.resume && resuming => {
                restart.resuming.insert(tab_id.to_owned(), launch.provider);
            }
            None if launch.resume => restart.report.continued.push(launch.provider),
            None => restart.report.fresh.push(launch.provider),
        }
    }

    /// The restart waiting to start `tab_id` again once its old process has
    /// gone, when there is one: such a tab is the restart's to start, and no
    /// other launch may start it meanwhile.
    fn restart_awaiting(&self, tab_id: &TabIdRef) -> Option<&PendingTabRestart> {
        self.pending_tab_restarts.iter().find(|restart| {
            !restart.dispatched
                && !restart.agent_deleted
                && !restart.stopped.contains(tab_id)
                && restart.tabs.iter().any(|(id, _)| id == tab_id)
        })
    }

    /// Why a launch of `tab_id` is refused right now, when a working-copy
    /// recreate is about to start it again: whatever asked, the tab's old
    /// process is still shutting down and the restart starts it the moment it
    /// has gone.
    pub fn restart_launch_refusal(
        &self,
        tab_id: &TabIdRef,
    ) -> Option<crate::status_text::StatusText> {
        let restart = self.restart_awaiting(tab_id)?;
        let (_, provider) = restart.tabs.iter().find(|(id, _)| id == tab_id)?;
        let label = self.session_by_id(&restart.session_id).map_or_else(
            || restart.session_id.clone(),
            super::super::model::AgentSession::display_label,
        );
        Some(crate::working_copy::restart_pending_launch_refusal(
            &label,
            provider.as_str(),
        ))
    }

    /// Whether a working-copy recreate is about to start another of
    /// `session_id`'s tabs again with `provider`, other than `tab_id`: that tab
    /// is the one getting the conversation back, so a launch beside it starts
    /// fresh, the same as beside a running one.
    pub(crate) fn restart_will_resume(
        &self,
        session_id: &str,
        tab_id: &TabIdRef,
        provider: &crate::model::ProviderKind,
    ) -> bool {
        let target = crate::config::resolve_provider(&self.config, provider).provider;
        self.pending_tab_restarts.iter().any(|restart| {
            restart.session_id == session_id
                && !restart.dispatched
                && !restart.agent_deleted
                && restart.tabs.iter().any(|(id, running)| {
                    id != tab_id
                        && crate::config::resolve_provider(&self.config, running).provider == target
                        && !restart.stopped.contains(id)
                })
        })
    }

    /// A deliberate stop of `tab_id` (stopped or closed) while a working-copy
    /// recreate waits to start it again: it stays stopped. Answers whether the
    /// tab was waiting.
    pub(crate) fn stop_tab_restart(&mut self, tab_id: &TabIdRef) -> bool {
        let Some(restart) = self.pending_tab_restarts.iter_mut().find(|restart| {
            !restart.dispatched
                && !restart.agent_deleted
                && !restart.stopped.contains(tab_id)
                && restart.tabs.iter().any(|(id, _)| id == tab_id)
        }) else {
            return false;
        };
        restart.stopped.insert(tab_id.to_owned());
        true
    }

    /// A deliberate stop or deletion of the whole agent while a working-copy
    /// recreate waits to start its tabs again: none of them starts. Answers the
    /// ids of the old processes still shutting down, so a stop can wait for
    /// them too.
    pub(crate) fn stop_agent_restarts(
        &mut self,
        session_id: &str,
        why: RestartsStop,
    ) -> Vec<String> {
        let mut waiting = Vec::new();
        for restart in &mut self.pending_tab_restarts {
            if restart.session_id != session_id || restart.dispatched {
                continue;
            }
            if why == RestartsStop::AgentDeleted {
                restart.agent_deleted = true;
            }
            for (id, _) in &restart.tabs {
                restart.stopped.insert(id.clone());
            }
            waiting.extend(restart.pending_ids.iter().cloned());
        }
        waiting
    }

    /// The launch that starts one of an agent's tabs again with `provider`,
    /// with whether it resumes: the agent's own launch for its slot tab, the
    /// dormant-tab launch for an extra one, so the resume decision and the
    /// completion words are the ones a manual start gets. `None` when the tab
    /// or its agent is gone.
    fn restart_tab_launch_request(
        &self,
        tab_id: &TabIdRef,
        provider: &crate::model::ProviderKind,
        pty_size: (u16, u16),
    ) -> Option<(crate::worker::AgentLaunchRequest, bool)> {
        if let Some(session) = self.session_for_slot_tab(tab_id).cloned() {
            let resolved = crate::config::resolve_provider(&self.config, provider);
            let resume = self.tab_resume_decision(
                &session,
                session.slot_tab_id(),
                &resolved.provider,
                crate::model::ConversationStart::Resume,
            );
            let status_message =
                self.agent_reconnect_status_message_for(&session, &resolved.provider, resume);
            let request = self
                .build_tab_launch_request(
                    session.slot_tab_id().to_owned(),
                    Some(provider.clone()),
                    session,
                    resume,
                    pty_size,
                    crate::worker::AgentLaunchKind::Reconnect { status_message },
                )
                .quiet_status_on(if resume.is_resume() {
                    crate::statusline::QuietSurfaces::BOTH
                } else {
                    crate::statusline::QuietSurfaces::LOUD
                });
            return Some((request, resume.is_resume()));
        }
        let request = self.dormant_tab_launch_request_as(tab_id, provider, pty_size)?;
        let resume = request.resume;
        Some((request, resume))
    }
}

#[cfg(test)]
mod recreate_tests {
    use super::*;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};

    /// Every provider the running tabs name, whatever their fate.
    fn every_provider(tabs: &crate::working_copy::RunningTabs) -> Vec<String> {
        tabs.follows
            .iter()
            .chain(&tabs.restartable)
            .chain(&tabs.left_running)
            .cloned()
            .collect()
    }

    /// An engine with one managed agent whose working copy has been deleted.
    fn engine_with_a_missing_working_copy() -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        engine.sessions.push(sample_session("s1", "p1", "feat"));
        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::Missing);
        (engine, tmp)
    }

    /// The action exists only where there is something to put back, so both
    /// surfaces leave it out rather than offering a disabled row.
    #[test]
    fn the_recreate_action_exists_only_for_a_managed_copy_that_is_gone() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        let inputs = engine
            .recreate_working_copy_inputs("s1")
            .expect("a managed agent whose copy is gone");
        assert_eq!(inputs.branch_name, "feat");
        assert_eq!(
            inputs.worktree_path,
            std::path::Path::new("/tmp/s1-worktree")
        );

        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::WorkingRepo);
        assert!(
            engine.recreate_working_copy_inputs("s1").is_none(),
            "a working copy that is there has nothing to recreate"
        );
        assert!(engine.recreate_working_copy_inputs("nope").is_none());
    }

    /// dux never creates, moves or removes a standalone agent's folder, so the
    /// action must not exist for one whatever its folder looks like.
    #[test]
    fn a_standalone_agent_is_never_offered_the_recreate() {
        let (mut engine, _tmp) = test_engine();
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                "/tmp/mine",
            ));
        engine
            .folder_repo_statuses
            .insert("sa1".to_string(), crate::git::FolderRepoStatus::Missing);

        assert!(engine.recreate_working_copy_inputs("sa1").is_none());
        let Err(refusal) =
            engine.begin_recreate_working_copy("sa1", crate::engine::TabsAfterRecreate::Leave)
        else {
            panic!("and the dispatch refuses it too")
        };
        assert!(
            format!("{refusal:#}").contains("only recreates a working copy it manages"),
            "{refusal:#}"
        );
    }

    /// The project record is where the branch would be checked out from, so its
    /// absence is a refusal with a way forward rather than a git error.
    #[test]
    fn a_missing_project_refuses_with_a_way_forward() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        engine.projects.clear();

        let Err(refusal) =
            engine.begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
        else {
            panic!("no repository to check out from")
        };
        let message = format!("{refusal:#}");
        assert!(message.contains("no longer in dux"), "{message}");
        assert!(message.contains("Add the project back"), "{message}");
    }

    /// A process still running in the deleted directory is no reason to leave
    /// that directory gone: the checkout runs, and the provider the inputs carry
    /// is what the surfaces word the consequence from.
    #[test]
    fn a_running_agent_is_recreated_under_its_live_tab() {
        for provider in ["claude", "codex"] {
            let (mut engine, _tmp) = engine_with_a_missing_working_copy();
            engine.sessions[0].provider = crate::model::ProviderKind::new(provider);
            let tab = engine.slot_tab_id_of(crate::ids::SessionIdRef::new("s1"));
            engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(tab.to_owned()));

            let inputs = engine
                .recreate_working_copy_inputs("s1")
                .expect("a live tab is no bar to putting the directory back");
            assert_eq!(
                every_provider(&inputs.running_tabs),
                vec![provider.to_string()]
            );
            assert!(
                engine
                    .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
                    .is_ok(),
                "and the dispatch runs it"
            );
        }
    }

    /// The sentence is about the CLI that is RUNNING. A dormant slot tab beside
    /// a live extra of another provider is the case the session's provider
    /// mirror gets backwards, in both directions.
    #[test]
    fn the_confirmations_providers_follow_the_live_tab_not_the_slot_mirror() {
        for (slot, extra) in [("claude", "codex"), ("codex", "claude")] {
            let (mut engine, _tmp) = engine_with_a_missing_working_copy();
            engine.sessions[0].provider = crate::model::ProviderKind::new(slot);
            engine.agent_tabs.insert(
                crate::ids::TabId::new("tab-b"),
                crate::model::AgentTab {
                    id: "tab-b".to_string(),
                    session_id: "s1".to_string(),
                    provider: crate::model::ProviderKind::new(extra),
                    sort_order: 1,
                    created_at: chrono::Utc::now(),
                },
            );
            engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(
                crate::ids::TabId::new("tab-b"),
            ));

            let inputs = engine
                .recreate_working_copy_inputs("s1")
                .expect("a managed agent whose copy is gone");
            assert_eq!(
                every_provider(&inputs.running_tabs),
                vec![extra.to_string()],
                "only the tab that is running has an answer to give"
            );
        }
    }

    /// With nothing running the confirmation still has to say what starting a
    /// tab would mean, so it falls back to the tab the agent opens on.
    #[test]
    fn a_dormant_agents_confirmation_falls_back_to_the_slot_provider() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        engine.sessions[0].provider = crate::model::ProviderKind::new("codex");

        let inputs = engine
            .recreate_working_copy_inputs("s1")
            .expect("a managed agent whose copy is gone");
        assert_eq!(
            inputs.running_tabs.restartable,
            vec!["codex".to_string()],
            "the dormant slot is what the body is written from"
        );
        assert!(
            inputs.restart_offer.is_empty(),
            "but nothing is running, so there is nothing to restart"
        );
    }

    /// The final's last sentence is about what is running when the checkout
    /// LANDS. A tab that was live when the user pressed and has ended by the
    /// time git answers must not be handed instructions for stopping it.
    #[test]
    fn the_final_reads_liveness_when_the_checkout_lands_not_at_dispatch() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        engine.sessions[0].provider = crate::model::ProviderKind::new("codex");
        let tab = engine
            .slot_tab_id_of(crate::ids::SessionIdRef::new("s1"))
            .to_owned();
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(tab.clone()));
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
            .expect("the press dispatches under a running tab");

        // The tab ends by itself while git works.
        engine.clear_in_flight(&crate::engine::InFlightKey::AgentLaunch(tab));

        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
                session_id: "s1".to_string(),
                outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
            });
        let crate::engine::EventReaction::Status(status) = reaction else {
            panic!("the checkout answers its own spinner")
        };
        assert!(
            status.message.ends_with(
                "Its tabs stay dormant; start one when you want the agent running there."
            ),
            "{}",
            status.message
        );
    }

    /// The same final with the tab still up names what that tab does next, in
    /// the provider's own terms.
    #[test]
    fn the_final_names_the_provider_of_a_tab_that_is_still_running() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        engine.sessions[0].provider = crate::model::ProviderKind::new("codex");
        let tab = engine
            .slot_tab_id_of(crate::ids::SessionIdRef::new("s1"))
            .to_owned();
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(tab));
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
            .expect("the press dispatches under a running tab");

        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
                session_id: "s1".to_string(),
                outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
            });
        let crate::engine::EventReaction::Status(status) = reaction else {
            panic!("the checkout answers its own spinner")
        };
        assert!(
            status.message.ends_with(
                "A running Codex tab cannot follow the folder by itself; restarting it continues \
                 its conversation in the recreated copy."
            ),
            "{}",
            status.message
        );
    }

    /// The Missing verdict only refreshes when the recreate finishes, so the
    /// row stays on screen for the whole of it and a second press would
    /// otherwise reach the checkout.
    #[test]
    fn a_second_press_is_refused_while_the_first_recreate_runs() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
            .expect("the first press dispatches");

        let Err(err) =
            engine.begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
        else {
            panic!("the second press is refused")
        };
        assert!(format!("{err:#}").contains("already recreating"), "{err:#}");

        // And the guard is released however the recreate ended, so the next
        // press works.
        engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            outcome: Err("the checkout failed".to_string()),
        });
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::RecreateWorkingCopy(
                "s1".to_string()
            )),
            "a failed recreate releases the guard too"
        );
    }

    /// A branch dux minted again from the source branch is dux's: the old
    /// lineage is gone from the repository, and a delete that read the stale
    /// provenance would leave behind a branch nobody else ever created.
    #[test]
    fn a_branch_minted_by_the_recreate_becomes_a_branch_dux_may_delete() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        {
            let session = engine.sessions.iter_mut().find(|s| s.id == "s1").unwrap();
            let managed = session.workspace.as_managed_mut().unwrap();
            managed.branch_provenance = crate::model::BranchProvenance::AttachedExisting;
            managed.initial_branch = "an-older-branch".to_string();
            let session = session.clone();
            engine.session_store.upsert_session(&session).unwrap();
        }
        assert!(
            !engine.sessions[0]
                .branch_provenance()
                .unwrap()
                .dux_may_delete_branch(),
            "precondition: dux would leave this branch alone"
        );

        let reaction =
            engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
                session_id: "s1".to_string(),
                outcome: Ok(crate::working_copy::RecreatedBranch::RecreatedFrom(
                    "main".to_string(),
                )),
            });
        assert!(
            matches!(reaction, crate::engine::EventReaction::Nothing),
            "nothing showed a spinner for a checkout nobody dispatched"
        );

        let managed = engine.sessions[0].workspace.as_managed().unwrap();
        assert_eq!(
            managed.branch_provenance,
            crate::model::BranchProvenance::CreatedByDux
        );
        assert_eq!(
            managed.initial_branch, "feat",
            "the agent was born again on this branch, so the old drift is gone"
        );
        let stored = engine
            .session_store
            .load_sessions()
            .unwrap()
            .into_iter()
            .find(|s| s.id == "s1")
            .expect("the row");
        let stored = stored.workspace.as_managed().unwrap().clone();
        assert_eq!(
            stored.branch_provenance,
            crate::model::BranchProvenance::CreatedByDux,
            "and it survives a restart"
        );
        assert_eq!(stored.initial_branch, "feat");
    }

    /// The other two arms touch nothing: a branch that was simply checked out
    /// again, or rebuilt from a remote that still holds it, is not one dux
    /// suddenly owns.
    #[test]
    fn a_recreate_that_minted_nothing_leaves_the_provenance_alone() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();
        {
            let session = engine.sessions.iter_mut().find(|s| s.id == "s1").unwrap();
            session
                .workspace
                .as_managed_mut()
                .unwrap()
                .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
            let session = session.clone();
            engine.session_store.upsert_session(&session).unwrap();
        }

        engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
        });

        assert_eq!(
            engine.sessions[0].branch_provenance().unwrap(),
            crate::model::BranchProvenance::AttachedExisting
        );
    }

    /// The busy names the agent, and the op is registered, so the spinner is
    /// heartbeated rather than timed out while git works.
    #[test]
    fn the_dispatch_raises_a_keyed_busy_naming_the_agent() {
        let (mut engine, _tmp) = engine_with_a_missing_working_copy();

        let reaction = engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
            .expect("the dispatch runs");
        let crate::engine::EventReaction::Status(status) = reaction else {
            panic!("a dispatch owes a busy")
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Busy);
        assert!(
            status.message.contains("Recreating the working copy"),
            "{}",
            status.message
        );
        assert!(status.message.contains("s1-title"), "{}", status.message);
        let key = status
            .key
            .expect("a busy is keyed so its final replaces it");
        assert!(engine.status_op_is_live(&key));
    }

    /// The missing-copy agent with its slot tab running `slot` and each extra
    /// `(tab id, provider)` tab running too, every one a `cat` that exits on
    /// SIGTERM. Every CLI has run in this agent before, so a launch may resume
    /// it, and every provider command is a shell that says something and then
    /// waits, so a launch runs nothing real and a resume is seen to take,
    /// except Claude's, a path that still names Claude: a running Claude tab
    /// follows the folder and is never started again here.
    fn agent_running(
        slot: &str,
        extras: &[(&str, &str)],
    ) -> (Engine, crate::test_scratch::ScratchDir, tempfile::TempDir) {
        let (mut engine, tmp) = engine_with_a_missing_working_copy();
        let cwd = tempfile::tempdir().expect("a directory for the stand-in processes");
        for (name, provider) in &mut engine.config.providers.commands {
            if name == "claude" {
                provider.command = cwd.path().join("claude").to_string_lossy().into_owned();
            } else {
                provider.command = "sh".to_string();
                provider.args = vec!["-c".to_string(), "echo ready; exec cat".to_string()];
            }
        }
        engine.sessions[0].provider = crate::model::ProviderKind::new(slot);
        for provider in ["claude", "codex", "opencode", "copilot", "grok"] {
            engine.sessions[0].mark_provider_started(&crate::model::ProviderKind::new(provider));
        }
        let spawn = || {
            PtyClient::spawn_with_env("cat", &[], cwd.path(), 24, 80, 1000, &[]).expect("spawn cat")
        };
        engine.providers.insert(TabId::new("s1-slot"), spawn());
        for (order, (id, provider)) in extras.iter().enumerate() {
            engine.agent_tabs.insert(
                TabId::new(*id),
                crate::engine::test_support::sample_tab(
                    id,
                    "s1",
                    provider,
                    i64::try_from(order).expect("tab index fits in i64") + 1,
                ),
            );
            engine.providers.insert(TabId::new(*id), spawn());
        }
        (engine, tmp, cwd)
    }

    /// The checkout lands successfully, and the reaction to it.
    fn checkout_lands(engine: &mut Engine) -> crate::engine::EventReaction {
        engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
        })
    }

    /// The checkout fails, and the reaction to it.
    fn checkout_fails(engine: &mut Engine) -> crate::engine::EventReaction {
        engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            outcome: Err("the checkout failed".to_string()),
        })
    }

    /// Reap, sweep and apply the worker events, as both surfaces do every
    /// tick, until the restart has started its tabs and answered its spinner.
    fn restart_completes(engine: &mut Engine) -> RecreateRestartSweep {
        restart_completes_launching(engine).0
    }

    /// [`restart_completes`], also answering the `(tab, provider)` of every
    /// launch that came back.
    fn restart_completes_launching(
        engine: &mut Engine,
    ) -> (RecreateRestartSweep, Vec<(String, String)>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut launches = Vec::new();
        let mut answered = Vec::new();
        loop {
            let _ = engine.sweep_resume_fallbacks((24, 80));
            let _ = engine.reap_terminating_ptys();
            while let Ok(event) = engine.worker_rx.try_recv() {
                let request = match &event {
                    crate::worker::WorkerEvent::AgentLaunchReady(data) => Some(&data.request),
                    crate::worker::WorkerEvent::AgentLaunchFailed(data) => Some(&data.request),
                    _ => None,
                };
                if let Some(request) = request {
                    answered.push((
                        request.tab_id.as_str().to_string(),
                        request.provider.as_str().to_string(),
                    ));
                }
                engine.process_worker_event(event);
            }
            let mut sweep = engine.sweep_recreate_restarts((24, 80));
            launches.append(&mut sweep.launches);
            if !sweep.finals.is_empty() {
                sweep.launches = launches;
                return (sweep, answered);
            }
            assert!(
                Instant::now() < deadline,
                "the old processes never reaped, or a launch never answered"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn final_message(outcome: &crate::engine::ResolvedFinal) -> String {
        match &outcome.outcome {
            crate::engine::Final::Message { text, .. } => text.clone(),
            crate::engine::Final::Clear => panic!("expected a message, got a clear"),
        }
    }

    /// The checkbox is offered only for a running CLI that cannot follow the
    /// folder and can pick its conversation back up: never for Claude, which
    /// follows it, and never for Copilot, which would lose its conversation and
    /// is named as left running instead.
    #[test]
    fn the_restart_is_offered_for_running_clis_that_can_continue() {
        let inputs = |slot: &str, extras: &[(&str, &str)]| {
            let (engine, _tmp, _cwd) = agent_running(slot, extras);
            engine
                .recreate_working_copy_inputs("s1")
                .expect("a managed agent whose copy is gone")
        };

        let claude = inputs("claude", &[]);
        assert!(claude.restart_offer.is_empty(), "Claude follows the folder");

        let codex = inputs("codex", &[]);
        assert_eq!(codex.restart_offer, vec!["codex".to_string()]);

        let with_copilot = inputs("codex", &[("tab-b", "copilot")]);
        assert_eq!(with_copilot.restart_offer, vec!["codex".to_string()]);
        assert_eq!(
            with_copilot.running_tabs.left_running,
            vec!["copilot".to_string()],
            "the confirmation names Copilot as left running"
        );

        let two_codex = inputs("codex", &[("tab-b", "codex")]);
        assert_eq!(
            two_codex.restart_offer,
            vec!["codex".to_string(), "codex".to_string()],
            "one entry per tab, in strip order"
        );

        let opencode = inputs("claude", &[("tab-b", "opencode")]);
        assert_eq!(opencode.restart_offer, vec!["opencode".to_string()]);
    }

    /// What a tab does with the recreated folder is a fact about the CLI it
    /// runs, so it is decided by the provider's command, not its name: a
    /// provider named anything whose command is Claude follows the folder, and
    /// one named `claude` that runs something else does not.
    #[test]
    fn a_running_tab_is_sorted_by_the_command_it_runs() {
        let (mut engine, _tmp, cwd) = agent_running("codex", &[("tab-b", "claude")]);
        engine.config.providers.commands.insert(
            "mine".to_string(),
            crate::config::ProviderCommandConfig {
                command: cwd.path().join("claude").to_string_lossy().into_owned(),
                ..Default::default()
            },
        );
        engine.sessions[0].provider = crate::model::ProviderKind::new("mine");
        let claude = engine
            .config
            .providers
            .commands
            .get_mut("claude")
            .expect("claude is configured");
        claude.command = "/usr/local/bin/something-else".to_string();
        assert!(claude.supports_session_resume());

        let inputs = engine
            .recreate_working_copy_inputs("s1")
            .expect("a managed agent whose copy is gone");
        assert_eq!(inputs.running_tabs.follows, vec!["mine".to_string()]);
        assert_eq!(inputs.running_tabs.restartable, vec!["claude".to_string()]);
        assert_eq!(inputs.restart_offer, vec!["claude".to_string()]);
    }

    /// The browser asks no CLI question of its own: the agent's view carries the
    /// same sorted tabs and the same offer the terminal UI's dialog is built
    /// from, and nothing while the working copy is there.
    #[test]
    fn the_agents_view_carries_the_recreate_offer() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[("tab-b", "copilot")]);
        let view = engine.session_view("s1").expect("the agent");
        let crate::viewmodel::AgentWorkspaceView::Managed {
            recreate: Some(recreate),
            ..
        } = view.workspace
        else {
            panic!(
                "a missing copy carries its recreate view: {:?}",
                view.workspace
            )
        };
        assert_eq!(recreate.restart_offer, vec!["codex".to_string()]);
        assert_eq!(recreate.running.left_running, vec!["copilot".to_string()]);

        engine
            .folder_repo_statuses
            .insert("s1".to_string(), crate::git::FolderRepoStatus::WorkingRepo);
        let view = engine.session_view("s1").expect("the agent");
        assert!(matches!(
            view.workspace,
            crate::viewmodel::AgentWorkspaceView::Managed { recreate: None, .. }
        ));
    }

    /// Ticked: every restartable tab is stopped politely before any starts,
    /// then each starts again through the ordinary resume decision. The first
    /// Codex tab gets the conversation back and the second starts fresh, the
    /// Copilot and Claude tabs are untouched, and the one spinner the user saw
    /// is answered by a final that says all of it.
    #[test]
    fn a_ticked_recreate_stops_every_tab_before_starting_any_again() {
        let (mut engine, _tmp, _cwd) = agent_running(
            "codex",
            &[
                ("tab-b", "codex"),
                ("tab-c", "copilot"),
                ("tab-d", "claude"),
            ],
        );
        let crate::engine::EventReaction::Status(busy) = engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs")
        else {
            panic!("a dispatch owes a busy")
        };
        let key = busy.key.expect("keyed");

        let crate::engine::EventReaction::Status(restarting) = checkout_lands(&mut engine) else {
            panic!("the checkout hands its spinner on to the restart")
        };
        assert_eq!(restarting.tone, crate::statusline::StatusTone::Busy);
        assert_eq!(
            restarting.key.as_deref(),
            Some(key.as_str()),
            "the same spinner"
        );
        assert!(
            restarting.message.contains("restarting its Codex tabs"),
            "{}",
            restarting.message
        );

        for stopped in ["s1-slot", "tab-b"] {
            assert!(!engine.providers.contains_key(TabIdRef::new(stopped)));
            assert!(
                !engine.tab_is_live(TabIdRef::new(stopped)),
                "nothing starts before every old process has gone"
            );
        }
        assert_eq!(
            engine.terminating_ptys.len(),
            2,
            "both asked to go, politely"
        );
        for untouched in ["tab-c", "tab-d"] {
            assert!(engine.providers.contains_key(TabIdRef::new(untouched)));
        }
        assert!(
            engine.sweep_recreate_restarts((24, 80)).launches.is_empty(),
            "the barrier holds until the reaper has seen them go"
        );

        let sweep = restart_completes(&mut engine);
        assert_eq!(sweep.launches.len(), 2);
        for restarted in ["s1-slot", "tab-b"] {
            assert!(
                engine.tab_is_live(TabIdRef::new(restarted)),
                "{restarted} is starting again"
            );
        }
        assert_eq!(sweep.finals.len(), 1);
        assert_eq!(
            sweep.finals[0].key, key,
            "the final answers the same spinner"
        );
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains(
                "Restarted the Codex tab, which continues its conversation in the recreated copy."
            ),
            "{message}"
        );
        assert!(
            message.contains(
                "The Codex tab started a fresh conversation instead, because only one tab per \
                 CLI can pick its conversation back up."
            ),
            "{message}"
        );
        assert!(message.contains("Copilot tab is left running"), "{message}");
        assert!(message.contains("Claude tab keeps working"), "{message}");
        assert!(engine.pending_tab_restarts.is_empty());
    }

    /// The restart stops exactly the tabs it reserved when it was asked. A tab
    /// whose launch completes while the checkout runs was never reserved, so
    /// somebody can attach to it meanwhile; it is left running, and the final
    /// says so rather than stopping it under them.
    #[test]
    fn a_tab_that_comes_up_during_the_checkout_is_left_running() {
        use crate::attachments::{ConnectionFacts, Surface, Target, TargetKind};
        let (mut engine, _tmp, cwd) = agent_running("codex", &[("tab-b", "codex")]);
        drop(engine.providers.remove(TabIdRef::new("tab-b")));
        engine
            .apply_wire(crate::wire::WireCommand::RecreateWorkingCopy {
                session_id: "s1".to_string(),
                restart_tabs: true,
            })
            .expect("the recreate starts");

        // tab-b's launch lands and a browser attaches to it, both allowed:
        // nothing reserved it.
        engine.providers.insert(
            TabId::new("tab-b"),
            PtyClient::spawn_with_env("cat", &[], cwd.path(), 24, 80, 1000, &[]).expect("spawn"),
        );
        engine.attachments.register(
            "e1",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("192.168.1.5".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        engine
            .attachments
            .attach(
                "e1",
                Target {
                    kind: TargetKind::Tab,
                    id: "tab-b".to_string(),
                    agent: Some("s1".to_string()),
                },
                None,
                None,
            )
            .expect("an unreserved tab can be attached to");

        checkout_lands(&mut engine);
        assert!(
            engine.providers.contains_key(TabIdRef::new("tab-b")),
            "the tab somebody attached to is not stopped"
        );
        assert!(!engine.providers.contains_key(TabIdRef::new("s1-slot")));

        let sweep = restart_completes(&mut engine);
        let message = final_message(&sweep.finals[0]);
        // tab-b still holds the Codex conversation, so the restarted tab
        // cannot take it.
        assert!(
            message.contains("The Codex tab started a fresh conversation instead"),
            "{message}"
        );
        assert!(
            message.contains(
                "The Codex tab that started while the copy was being recreated was left running"
            ),
            "{message}"
        );
    }

    /// A reserved tab whose process exits while the checkout runs has nothing
    /// left to restart, and the final still says what happened to it rather
    /// than falling back to the sentence about running tabs.
    #[test]
    fn a_reserved_tab_that_exits_during_the_checkout_is_named() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");
        drop(engine.providers.remove(TabIdRef::new("s1-slot")));

        let crate::engine::EventReaction::Status(status) = checkout_lands(&mut engine) else {
            panic!("the checkout answers its spinner")
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Info);
        assert!(
            status.message.contains(
                "The Codex tab stopped while the copy was being recreated, so dux did not \
                 restart it"
            ),
            "{}",
            status.message
        );
        assert!(engine.pending_tab_restarts.is_empty());
    }

    /// When no reserved tab is left to restart, a tab that came up during the
    /// checkout is still named as left running, beside the reserved one that
    /// exited.
    #[test]
    fn a_tab_that_came_up_is_named_when_no_reserved_tab_is_left() {
        let (mut engine, _tmp, cwd) = agent_running("codex", &[("tab-b", "codex")]);
        drop(engine.providers.remove(TabIdRef::new("tab-b")));
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");
        drop(engine.providers.remove(TabIdRef::new("s1-slot")));
        engine.providers.insert(
            TabId::new("tab-b"),
            PtyClient::spawn_with_env("cat", &[], cwd.path(), 24, 80, 1000, &[]).expect("spawn"),
        );

        let crate::engine::EventReaction::Status(status) = checkout_lands(&mut engine) else {
            panic!("the checkout answers its spinner")
        };
        assert!(
            status.message.contains(
                "The Codex tab that started while the copy was being recreated was left running"
            ),
            "{}",
            status.message
        );
        assert!(
            status
                .message
                .contains("The Codex tab stopped while the copy was being recreated"),
            "{}",
            status.message
        );
        assert!(engine.providers.contains_key(TabIdRef::new("tab-b")));
    }

    /// An extra tab's exit names the provider that ran in it, not the one it
    /// was switched to for its next launch.
    #[test]
    fn an_extra_tabs_exit_is_labelled_with_the_provider_that_ran() {
        let (mut engine, _tmp, _cwd) = agent_running("opencode", &[("tab-b", "codex")]);
        engine
            .agent_tabs
            .get_mut(TabIdRef::new("tab-b"))
            .expect("tab-b")
            .provider = crate::model::ProviderKind::new("claude");
        engine.running_provider_pins.insert(
            TabId::new("tab-b"),
            crate::model::ProviderKind::new("codex"),
        );
        let (_, label) = engine.exited_tab_owner_and_label(Some("s1"), &TabId::new("tab-b"));
        assert!(label.starts_with("codex on "), "{label}");
    }

    /// A running tab keeps the provider it was started with until it exits,
    /// whatever the agent or the tab has been switched to since. The restart
    /// continues THAT conversation, so it starts the provider the tab was
    /// running, for the agent's first tab and for an extra one alike.
    #[test]
    fn a_restart_starts_the_provider_the_tab_was_running() {
        let (mut engine, _tmp, _cwd) = agent_running("opencode", &[("tab-b", "codex")]);
        // A provider change waiting for the next launch on both tabs.
        engine.sessions[0].provider = crate::model::ProviderKind::new("claude");
        engine.running_provider_pins.insert(
            TabId::new("s1-slot"),
            crate::model::ProviderKind::new("opencode"),
        );
        engine
            .agent_tabs
            .get_mut(TabIdRef::new("tab-b"))
            .expect("tab-b")
            .provider = crate::model::ProviderKind::new("claude");
        engine.running_provider_pins.insert(
            TabId::new("tab-b"),
            crate::model::ProviderKind::new("codex"),
        );
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");
        checkout_lands(&mut engine);

        let (sweep, mut launched) = restart_completes_launching(&mut engine);
        launched.sort();
        assert_eq!(
            launched,
            vec![
                ("s1-slot".to_string(), "opencode".to_string()),
                ("tab-b".to_string(), "codex".to_string()),
            ]
        );
        let session = engine.sessions[0].clone();
        for (tab, provider) in [("s1-slot", "opencode"), ("tab-b", "codex")] {
            assert_eq!(
                engine
                    .tab_running_provider(&session, TabIdRef::new(tab))
                    .as_str(),
                provider,
                "{tab} still says what it runs"
            );
        }
        let message = final_message(&sweep.finals[0]);
        assert!(message.contains("Restarted the "), "{message}");
        assert!(!message.contains("Claude"), "{message}");
    }

    /// A restarted tab is reported only once its launch has answered: the
    /// spinner stays up meanwhile, and a launch that fails is named as failed
    /// rather than as continuing.
    #[test]
    fn a_restart_reports_a_launch_that_failed() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine
            .config
            .providers
            .commands
            .get_mut("codex")
            .expect("codex is configured")
            .command = "dux-test-no-such-cli".to_string();
        let crate::engine::EventReaction::Status(busy) = engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs")
        else {
            panic!("a dispatch owes a busy")
        };
        let key = busy.key.expect("keyed");
        checkout_lands(&mut engine);

        // The old process reaps and the launch is dispatched, but nothing is
        // reported until the launch itself answers.
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let _ = engine.reap_terminating_ptys();
            let sweep = engine.sweep_recreate_restarts((24, 80));
            assert!(
                sweep.finals.is_empty(),
                "no final before the launch answers"
            );
            if !sweep.launches.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "the old process never reaped");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(engine.status_op_is_live(&key), "the spinner is still up");

        let sweep = restart_completes(&mut engine);
        assert_eq!(sweep.finals[0].key, key);
        let message = final_message(&sweep.finals[0]);
        assert!(
            !message.contains("continues its conversation"),
            "a failed launch continues nothing: {message}"
        );
        assert!(
            message.contains("dux could not start the Codex tab again"),
            "{message}"
        );
        assert!(
            matches!(
                &sweep.finals[0].outcome,
                crate::engine::Final::Message { tone, .. }
                    if *tone == crate::statusline::StatusTone::Warning
            ),
            "a restart that failed is a warning"
        );
        assert!(engine.pending_tab_restarts.is_empty());
    }

    /// Force-stopping the agent while its tabs shut down is the newer request:
    /// nothing starts again, and the spinner is still answered, saying so.
    #[test]
    fn a_force_stop_during_the_restart_starts_nothing_again() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");
        checkout_lands(&mut engine);
        engine.force_detach_session("s1");

        let sweep = restart_completes(&mut engine);
        assert!(sweep.launches.is_empty(), "nothing is started again");
        assert!(!engine.tab_is_live(TabIdRef::new("s1-slot")));
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains("dux did not restart the Codex tab"),
            "{message}"
        );
    }

    /// A failed checkout stops nothing: the tabs it would have restarted are
    /// still running, and the final is the failure.
    #[test]
    fn a_failed_recreate_restarts_nothing() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");

        let crate::engine::EventReaction::Status(status) = checkout_fails(&mut engine) else {
            panic!("the failure answers the spinner")
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Error);
        assert!(engine.providers.contains_key(TabIdRef::new("s1-slot")));
        assert!(engine.terminating_ptys.is_empty());
        assert!(engine.pending_tab_restarts.is_empty());
    }

    /// Unticked is the old behaviour: the Codex tab is left running and the
    /// final says what restarting it would do.
    #[test]
    fn an_unticked_recreate_leaves_the_tabs_running() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Leave)
            .expect("the dispatch runs");

        let crate::engine::EventReaction::Status(status) = checkout_lands(&mut engine) else {
            panic!("the checkout answers its own spinner")
        };
        assert_eq!(status.tone, crate::statusline::StatusTone::Info);
        assert!(
            status.message.ends_with(
                "A running Codex tab cannot follow the folder by itself; restarting it continues \
                 its conversation in the recreated copy."
            ),
            "{}",
            status.message
        );
        assert!(engine.providers.contains_key(TabIdRef::new("s1-slot")));
        assert!(engine.terminating_ptys.is_empty());
    }

    /// The restart stops tabs, so it goes through the attachment guard like any
    /// other stop: refused, naming who, while somebody else is attached to a tab
    /// it would restart, and nothing is checked out. Unticked it stops nothing
    /// and is not guarded. Allowed, what it would stop stays reserved until the
    /// recreate's final.
    #[test]
    fn a_ticked_recreate_honours_the_attachment_guard() {
        use crate::attachments::{ConnectionFacts, Surface, Target, TargetKind};
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine.attachments.register(
            "e1",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("192.168.1.5".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        let slot = || Target {
            kind: TargetKind::Tab,
            id: "s1-slot".to_string(),
            agent: Some("s1".to_string()),
        };
        // e1 drove the agent and was looking at the tab when its connection
        // was lost.
        engine
            .attachments
            .lose_a_driver("e1", slot(), Instant::now(), Duration::from_secs(300));
        let recreate = |restart_tabs| crate::wire::WireCommand::RecreateWorkingCopy {
            session_id: "s1".to_string(),
            restart_tabs,
        };

        let refused = match engine.apply_wire(recreate(true)) {
            Ok(_) => panic!("the restart went ahead over somebody attached"),
            Err(refused) => refused.to_string(),
        };
        assert!(refused.contains("192.168.1.5"), "{refused}");
        assert!(
            !engine.is_in_flight(&crate::engine::InFlightKey::RecreateWorkingCopy(
                "s1".to_string()
            )),
            "nothing was checked out"
        );

        engine
            .attachments
            .deregister("e1", crate::attachments::Ending::Deliberate);
        engine
            .apply_wire(recreate(true))
            .expect("nobody is attached any more");
        assert!(
            engine.attachments.attach("e1", slot(), None, None).is_err(),
            "the tab it will restart stays reserved until the recreate's final"
        );
    }

    #[test]
    fn an_unticked_recreate_is_not_guarded() {
        use crate::attachments::{ConnectionFacts, Surface, Target, TargetKind};
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine.attachments.register(
            "e1",
            ConnectionFacts {
                surface: Surface::Browser,
                device: Some("Firefox".to_string()),
                address: Some("192.168.1.5".parse().unwrap()),
                verified: false,
                events: true,
                browser: None,
            },
            None,
        );
        // e1 drove the agent and was looking at the tab when its connection
        // was lost.
        engine.attachments.lose_a_driver(
            "e1",
            Target {
                kind: TargetKind::Tab,
                id: "s1-slot".to_string(),
                agent: Some("s1".to_string()),
            },
            Instant::now(),
            Duration::from_secs(300),
        );
        engine
            .apply_wire(crate::wire::WireCommand::RecreateWorkingCopy {
                session_id: "s1".to_string(),
                restart_tabs: false,
            })
            .expect("a recreate that stops nothing goes ahead");
    }

    /// The recreate is asked to restart the agent's tabs and its checkout has
    /// landed, so the tabs it restarts are shutting down.
    fn restart_under_way(engine: &mut Engine) {
        engine
            .begin_recreate_working_copy("s1", crate::engine::TabsAfterRecreate::Restart)
            .expect("the dispatch runs");
        checkout_lands(engine);
    }

    /// A polite stop of the agent while its tabs shut down for the restart is
    /// the newer request, exactly as a force stop is: the stop waits for the
    /// old processes, nothing starts again, and the final says it was stopped.
    #[test]
    fn a_polite_stop_during_the_restart_starts_nothing_again() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        restart_under_way(&mut engine);
        assert!(
            matches!(
                engine.begin_detach_session("s1"),
                DetachSessionOutcome::Started { .. }
            ),
            "the stop waits for the old process the restart is shutting down"
        );

        let sweep = restart_completes(&mut engine);
        assert!(sweep.launches.is_empty(), "nothing is started again");
        assert!(!engine.tab_is_live(TabIdRef::new("s1-slot")));
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains(
                "dux did not restart the Codex tab, because it was stopped while its old \
                 process shut down."
            ),
            "{message}"
        );
    }

    /// Stopping one tab the restart is waiting on keeps that tab stopped; the
    /// others still start again.
    #[test]
    fn stopping_a_tab_during_the_restart_keeps_it_stopped() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[("tab-b", "opencode")]);
        restart_under_way(&mut engine);
        assert!(
            engine.kill_tab_runtime("tab-b").killed,
            "a stop of a tab the restart holds is a stop"
        );

        let sweep = restart_completes(&mut engine);
        assert!(engine.tab_is_live(TabIdRef::new("s1-slot")));
        assert!(!engine.tab_is_live(TabIdRef::new("tab-b")));
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains(
                "dux did not restart the Opencode tab, because it was stopped while its old \
                 process shut down."
            ),
            "{message}"
        );
    }

    /// Closing a tab the restart is waiting on closes it rather than leaving
    /// it to be started again.
    #[test]
    fn closing_a_tab_during_the_restart_does_not_restart_it() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[("tab-b", "opencode")]);
        restart_under_way(&mut engine);
        engine.close_tab("s1", "tab-b").expect("the tab closes");

        let sweep = restart_completes(&mut engine);
        assert!(engine.tab_is_live(TabIdRef::new("s1-slot")));
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains(
                "dux did not restart the Opencode tab, because it was stopped while its old \
                 process shut down."
            ),
            "{message}"
        );
    }

    /// A close that is refused leaves the tab where it was, so the restart
    /// still starts it again.
    #[test]
    fn a_refused_close_during_the_restart_still_restarts_the_tab() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        restart_under_way(&mut engine);
        engine
            .close_tab("s1", "s1-slot")
            .expect_err("the only tab cannot be closed");

        let sweep = restart_completes(&mut engine);
        assert_eq!(sweep.launches.len(), 1, "the tab starts again");
    }

    /// Deleting the agent while its tabs shut down starts nothing, and the
    /// final says the agent was deleted rather than telling the user to start
    /// its tabs.
    #[test]
    fn deleting_the_agent_during_the_restart_says_it_was_deleted() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        restart_under_way(&mut engine);
        let _ = engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Keep, None);

        let sweep = restart_completes(&mut engine);
        assert!(sweep.launches.is_empty(), "nothing is started again");
        let message = final_message(&sweep.finals[0]);
        assert_eq!(
            message,
            "Agent \"s1-title\" was deleted while dux was restarting its tabs in its recreated \
             working copy, so none of them was started again."
        );
    }

    /// Removing the agent's project removes the agent, which the restart
    /// treats the same as deleting it.
    #[test]
    fn removing_the_project_during_the_restart_says_the_agent_was_deleted() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        let session = engine.sessions[0].clone();
        engine.session_store.upsert_session(&session).unwrap();
        restart_under_way(&mut engine);
        engine
            .apply(crate::engine::Command::RemoveProject {
                project_id: "p1".to_string(),
                project_name: "p1".to_string(),
            })
            .expect("the project is removed");

        let sweep = restart_completes(&mut engine);
        assert!(sweep.launches.is_empty(), "nothing is started again");
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains("was deleted while dux was restarting"),
            "{message}"
        );
    }

    /// While the restart waits for a tab's old process to go, the tab is the
    /// restart's to start: an explicit start of the agent or of the tab is
    /// refused, saying why, and the restart still starts it once the old
    /// process has gone.
    #[test]
    fn a_tab_being_restarted_cannot_be_launched_by_anything_else() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[("tab-b", "opencode")]);
        restart_under_way(&mut engine);

        let session = engine.sessions[0].clone();
        let slot = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: "Reconnecting".into(),
            },
        );
        let crate::engine::EventReaction::DispatchAgentLaunchView(view) = engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(slot),
            })
            .expect("the dispatch answers")
        else {
            panic!("a launch answers with its view")
        };
        assert!(!view.launched, "the agent's tab is the restart's to start");
        let status = view.status.expect("the refusal is said");
        assert!(
            status.message.contains(
                "The Codex tab of agent \"s1-title\" is being restarted after its working copy \
                 was recreated; it starts again by itself once its old process has exited."
            ),
            "{}",
            status.message
        );
        let request = engine
            .dormant_tab_launch_request("tab-b", (24, 80))
            .expect("the tab has a launch");
        let crate::engine::EventReaction::DispatchAgentLaunchView(view) = engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("the dispatch answers")
        else {
            panic!("a launch answers with its view")
        };
        assert!(!view.launched, "the tab is the restart's to start");
        let status = view.status.expect("the refusal is said");
        assert!(
            status.message.contains(
                "The Opencode tab of agent \"s1-title\" is being restarted after its working \
                 copy was recreated"
            ),
            "{}",
            status.message
        );
        assert!(!engine.tab_is_live(TabIdRef::new("s1-slot")));
        assert!(!engine.tab_is_live(TabIdRef::new("tab-b")));

        let sweep = restart_completes(&mut engine);
        let message = final_message(&sweep.finals[0]);
        assert!(!message.contains("did not restart"), "{message}");
        assert!(engine.tab_is_live(TabIdRef::new("s1-slot")));
        assert!(engine.tab_is_live(TabIdRef::new("tab-b")));
    }

    /// A tab of the same CLI that is not being restarted can still start
    /// meanwhile, but fresh: the tab being restarted is the one getting the
    /// conversation back.
    #[test]
    fn a_launch_beside_a_tab_being_restarted_starts_fresh() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        engine.agent_tabs.insert(
            TabId::new("tab-c"),
            crate::engine::test_support::sample_tab("tab-c", "s1", "codex", 5),
        );
        restart_under_way(&mut engine);
        let session = engine.sessions[0].clone();
        assert!(
            !engine
                .tab_resume_decision(
                    &session,
                    TabIdRef::new("tab-c"),
                    &crate::model::ProviderKind::new("codex"),
                    crate::model::ConversationStart::Resume
                )
                .is_resume(),
            "the old Codex process is still shutting down to be restarted"
        );

        let sweep = restart_completes(&mut engine);
        let message = final_message(&sweep.finals[0]);
        assert!(
            message.contains("Restarted the Codex tab, which continues its conversation"),
            "{message}"
        );
    }

    /// A restarted tab that resumed is not reported as continuing its
    /// conversation until the resume is known to have taken: a resume that
    /// exits saying nothing is relaunched fresh by the resume fallback, and the
    /// final says so, with the spinner up until then.
    #[test]
    fn a_resume_that_does_not_take_is_reported_as_a_fresh_start() {
        let (mut engine, _tmp, _cwd) = agent_running("codex", &[]);
        let codex = engine
            .config
            .providers
            .commands
            .get_mut("codex")
            .expect("codex is configured");
        codex.command = "true".to_string();
        codex.args = Vec::new();
        restart_under_way(&mut engine);

        let (sweep, launched) = restart_completes_launching(&mut engine);
        assert_eq!(
            launched.len(),
            2,
            "the resume and the fresh launch after it: {launched:?}"
        );
        let message = final_message(&sweep.finals[0]);
        assert!(
            !message.contains("continues its conversation"),
            "the resume did not take: {message}"
        );
        assert!(
            message.contains(
                "The Codex tab could not pick its conversation back up, so dux started it with \
                 a fresh conversation."
            ),
            "{message}"
        );
    }

    /// A restart of a tab whose provider is no longer configured launches the
    /// fallback, and records the fallback as what the tab runs.
    #[test]
    fn a_restart_of_a_missing_provider_records_the_fallback_it_starts() {
        let (mut engine, tmp) = test_engine();
        let mut session = sample_session("s1", "p1", "feat/restart");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            tmp.path().to_string_lossy().into_owned();
        session.provider = crate::model::ProviderKind::new("codex");
        let slot = session.slot_tab_id().to_owned();
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        let op = crate::engine::status_op("Recreating...")
            .resolve_in_handler(|_| crate::engine::Final::info("done"));
        let mut restart = PendingTabRestart {
            session_id: "s1".to_string(),
            op,
            branch: crate::working_copy::RecreatedBranch::RecreatedFrom("feat/restart".to_string()),
            live: crate::working_copy::RunningTabs::default(),
            pending_ids: std::collections::HashSet::new(),
            tabs: vec![(slot.clone(), crate::model::ProviderKind::new("ghost"))],
            forced: false,
            grace_seconds: 5,
            stopped: std::collections::HashSet::new(),
            agent_deleted: false,
            report: crate::working_copy::TabRestartReport::default(),
            dispatched: false,
            launching: std::collections::HashMap::new(),
            resuming: std::collections::HashMap::new(),
        };
        let mut launches = Vec::new();
        engine.dispatch_tab_restarts(&mut restart, (24, 80), &mut launches);

        let fallback = engine.config.default_provider();
        assert_eq!(
            engine.running_provider_pins.get(slot.as_ref_id()),
            Some(&fallback),
            "the tab runs the fallback, so the fallback is what is pinned"
        );
        assert_eq!(
            restart
                .launching
                .get(slot.as_ref_id())
                .map(|launch| launch.provider.as_str()),
            Some(fallback.as_str())
        );
    }
}

/// The final a working-copy recreate ends on, for both surfaces: decided where
/// the outcome lands, because what a tab does with the recreated folder is a
/// fact about the processes running when the checkout finished.
fn recreate_final(
    outcome: &crate::engine::RecreateOutcome,
    agent_label: &str,
    worktree_path: &std::path::Path,
    branch_name: &str,
) -> crate::engine::Final {
    match &outcome.result {
        Ok(_)
            if outcome
                .restart
                .as_ref()
                .is_some_and(|report| report.agent_deleted) =>
        {
            crate::engine::Final::info(crate::working_copy::recreate_agent_deleted_message(
                agent_label,
            ))
        }
        Ok(branch) => {
            let message = crate::working_copy::recreate_success_message(
                agent_label,
                worktree_path,
                branch_name,
                branch,
                &outcome.live,
                outcome.restart.as_ref(),
            );
            // A tab that could not be started again is a session
            // the user now has to start by hand.
            if outcome
                .restart
                .as_ref()
                .is_some_and(super::super::working_copy::TabRestartReport::needs_attention)
            {
                crate::engine::Final::warning(message)
            } else {
                crate::engine::Final::info(message)
            }
        }
        Err(err) => crate::engine::Final::error(crate::status_text![
            "Could not recreate the working copy for agent ",
            q(agent_label),
            " at ",
            n(crate::home_path::shorten_home(worktree_path)),
            format!(
                ": \
             {}",
                err
            )
        ]),
    }
}

#[cfg(test)]
mod tests {

    /// The tone and the plain words of a final, the terminal UI's reading of
    /// it. A final built from parts also carries them, which the literal a test
    /// writes does not, so the words are what these tests compare.
    fn final_words(outcome: &crate::engine::Final) -> (crate::statusline::StatusTone, &str) {
        match outcome {
            crate::engine::Final::Message { tone, text, .. } => (*tone, text.as_str()),
            crate::engine::Final::Clear => panic!("expected a message, got a clear"),
        }
    }
    use crate::ids::{TabId, TabIdRef};
    use crate::tab_verdict::TabRunEnding;
    use std::path::Path;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use super::PrunedPtyKind;
    use super::TerminatingPty;
    use super::{ClosedTabExit, clean_exit_closes_tab_row, closed_tab_exit_notice};
    use super::{
        PrunedPty, agent_exit_with_companion_notice, closed_terminal_notice,
        closed_terminal_row_notice, detached_agent_notice,
    };
    use super::{RAPID_EXIT_WINDOW, rapid_exit_ends_run_badly, refused_resume_excerpt};
    use super::{REAPED_DRAIN_GRACE, agent_pty_ready_to_prune};
    use super::{format_shutdown_result, format_shutdown_start};
    use crate::engine::Engine;
    use crate::engine::test_support::{sample_project, sample_session, sample_tab, test_engine};
    use crate::model::SessionStatus;
    use crate::pty::PtyClient;
    use tempfile::TempDir;

    /// A refusal that REACHES the exit path, as a `printf` argument.
    ///
    /// Any refusal with readable words in it reaches here: the resume-fallback
    /// sweep runs first and relaunches fresh only for a resume that said nothing
    /// at all. Six rows is the shape the warning actually has to word; the last
    /// two are the ones it quotes.
    const REFUSAL_ROWS: &str = "Resuming your conversation.\\n\
                                Looking for a session to continue.\\n\
                                Found session 9f2 for this directory.\\n\
                                That session cannot be continued here.\\n\
                                Your most recent conversation is running in the background.\\n\
                                Use `agents` to attach to it.\\n";

    /// Spawn a real `cat`-backed `PtyClient` in the given working directory.
    /// `cat` echoes stdin and exits 0 on EOF, and exits on SIGTERM, making it
    /// a safe stand-in for both clean-exit and shutdown tests.
    fn spawn_cat(cwd: &Path) -> PtyClient {
        PtyClient::spawn_with_env("cat", &[], cwd, 24, 80, 1000, &[]).expect("spawn cat")
    }

    /// A clean exit (code 0) of an EXTRA tab is the user deliberately ending
    /// that conversation (e.g. typing /exit): prune closes the tab's row too,
    /// so no dead pill lingers in the strip. Nothing of value is lost: the
    /// provider's conversation history lives in the worktree, not the row. A
    /// non-zero exit keeps the row: the dormant relaunch screen is the
    /// crash-diagnosis surface.
    #[test]
    fn prune_closes_extra_tab_row_on_clean_exit_and_keeps_it_on_crash() {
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
        engine.sessions.push(session);
        engine.agent_tabs.insert(
            TabId::new("tab-clean"),
            sample_tab("tab-clean", "s1", "claude", 1),
        );
        engine.agent_tabs.insert(
            TabId::new("tab-crash"),
            sample_tab("tab-crash", "s1", "codex", 2),
        );

        let spawn = |code: &str| {
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), format!("exit {code}")],
                worktree.path(),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh")
        };
        engine.providers.insert(TabId::new("tab-clean"), spawn("0"));
        engine.providers.insert(TabId::new("tab-crash"), spawn("3"));
        // The deliberate end this test is about is somebody typing /exit, and
        // `sh -c "exit 0"` is over in milliseconds. Without the input stamp the
        // rapid-exit rule reads it as a provider that never came up, which is a
        // bad ending and keeps the row: a different case, covered by
        // `prune_keeps_an_extra_tab_row_when_a_clean_exit_was_instant`.
        engine.note_pty_input("tab-clean");

        // Wait until BOTH facts prune needs are in for both tabs, end of input
        // AND a reaped exit status, then prune ONCE.
        //
        // Waiting on either one alone is what makes this test race, and it has
        // raced in both directions. They are different facts arriving from
        // different places: `try_wait` reaps the child and stamps the reap
        // instant, while `is_exited` is set by the reader thread at EOF on the
        // PTY read side. `agent_pty_ready_to_prune` REFUSES to prune until it
        // holds both (or the grace expires), because each is read exactly once
        // and cannot be recovered later: pruning without the drain captures a
        // crash excerpt off an unfilled buffer, and pruning without the status
        // records `None`, which is what stops a clean exit from closing its row.
        // Break on either arm alone and the single prune below can return
        // nothing, firing the "clean tab pruned" expect. A single prune, rather
        // than a retry loop, is deliberate: with both facts in hand the prune
        // MUST take both tabs, and a loop would stop pinning that.
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let all_done = ["tab-clean", "tab-crash"].iter().all(|id| {
                engine
                    .providers
                    .get_mut(TabIdRef::new(id))
                    .is_some_and(|c| c.is_exited() && c.try_wait().is_some())
            });
            if all_done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the tab PTYs never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
        let pruned = engine.prune_exited_ptys();

        let clean = pruned
            .iter()
            .find(|p| p.id == "tab-clean")
            .expect("clean tab pruned");
        assert!(
            clean.tab_closed,
            "a clean extra-tab exit must close the tab row"
        );
        assert!(
            !engine.agent_tabs.contains_key(TabIdRef::new("tab-clean")),
            "the cleanly-exited tab's row must be gone"
        );

        let crash = pruned
            .iter()
            .find(|p| p.id == "tab-crash")
            .expect("crashed tab pruned");
        assert!(
            !crash.tab_closed,
            "a non-zero exit must keep the tab row for diagnosis/relaunch"
        );
        assert!(
            engine.agent_tabs.contains_key(TabIdRef::new("tab-crash")),
            "the crashed tab's dormant row must survive"
        );
        assert!(
            engine.tab_last_run_failed("tab-crash"),
            "a non-zero exit must record the tab's last run as failed, so selecting \
             it shows the diagnosis surface instead of starting it again"
        );
        assert!(
            !engine.tab_last_run_failed("tab-clean"),
            "a clean exit leaves a clean slate"
        );
    }

    /// An EXTRA tab whose provider came up and quit inside the rapid-exit window
    /// keeps its row, exit code 0 or not. The verdict and the row-close were two
    /// answers to one question and they disagreed: the prune recorded the tab's
    /// last run as failed and then deleted the row, which clears that very
    /// verdict, so a provider that never came up left nothing behind at all.
    #[test]
    fn prune_keeps_an_extra_tab_row_when_a_clean_exit_was_instant() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        engine.sessions.push(session);
        let tab = TabId::new("tab-instant");
        engine
            .agent_tabs
            .insert(tab.clone(), sample_tab("tab-instant", "s1", "claude", 1));
        engine
            .providers
            .insert(tab.clone(), spawn_exit(worktree.path(), "0"));

        wait_for_exit(&mut engine, &tab);
        let pruned = engine.prune_exited_ptys();

        let entry = pruned
            .iter()
            .find(|p| p.id == tab.as_str())
            .expect("the tab must actually be pruned for this test to say anything");
        assert!(
            !entry.tab_closed,
            "a run that was over in a blink is a provider that never came up, so \
             the row is the diagnosis surface rather than a conversation somebody ended"
        );
        assert!(
            engine.agent_tabs.contains_key(tab.as_ref_id()),
            "the row must survive to be selected again"
        );
        assert!(
            engine.tab_last_run_failed(tab.as_str()),
            "and the verdict must survive with it, or selecting the tab starts the \
             same doomed run again"
        );
        assert_eq!(
            engine
                .tab_run_verdict(tab.as_str())
                .map(|verdict| verdict.ending.clone()),
            Some(TabRunEnding::RapidCleanExit),
            "the status said nothing was wrong, so the BRIEFNESS is the whole \
             diagnosis and the card must be able to say so"
        );
    }

    /// A run that was BOTH over in a blink and non-zero records the STATUS, not
    /// the rapid-exit kind. The status is the more informative of the two
    /// answers, and the rapid kind exists only for the case whose whole point is
    /// that the status said nothing was wrong.
    #[test]
    fn a_rapid_non_zero_exit_records_the_status_rather_than_the_blink() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        engine.sessions.push(session);
        let tab = TabId::new("tab-instant-crash");
        engine.agent_tabs.insert(
            tab.clone(),
            sample_tab("tab-instant-crash", "s1", "claude", 1),
        );
        // Exits immediately AND non-zero, so both rules fire at once.
        engine
            .providers
            .insert(tab.clone(), spawn_exit(worktree.path(), "9"));

        wait_for_exit(&mut engine, &tab);
        let _ = engine.prune_exited_ptys();

        assert_eq!(
            engine
                .tab_run_verdict(tab.as_str())
                .map(|verdict| verdict.ending.clone()),
            Some(TabRunEnding::ExitedWithStatus { status: 9 }),
            "the number the provider exited with beats \"it was quick\""
        );
    }

    /// An explicit stop clears the recorded failure, so the next selection starts
    /// the tab again rather than meeting the diagnosis surface for a run the user
    /// has already dealt with. `clear_tab_runtime` is where every deliberate end
    /// funnels, which is why the clear lives there.
    #[test]
    fn a_deliberate_teardown_clears_a_recorded_failure() {
        let (mut engine, _tmp) = test_engine();
        engine.mark_tab_run_failed(
            TabIdRef::new("s1-slot"),
            crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 },
            Vec::new(),
        );
        assert!(engine.tab_last_run_failed("s1-slot"));
        engine.clear_tab_runtime(TabIdRef::new("s1-slot"));
        assert!(
            !engine.tab_last_run_failed("s1-slot"),
            "a stop, a force reconnect, a close or a delete all give the tab a clean slate"
        );
    }

    /// An ORPHAN PTY (one whose tab belongs to no session any more) exiting
    /// non-zero records nothing. Nothing can ever ask about that tab again, so
    /// the entry would sit in the map for the life of the process, one per
    /// orphan. Same existence guard the launch-failed path applies.
    #[test]
    fn prune_records_no_failure_for_an_orphan_ptys_non_zero_exit() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        // No session, no `agent_tabs` row: just a live PTY under a tab id.
        engine.providers.insert(
            TabId::new("tab-orphan"),
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), "exit 3".to_string()],
                worktree.path(),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh"),
        );

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let done = engine
                .providers
                .get_mut(TabIdRef::new("tab-orphan"))
                .is_some_and(|c| c.is_exited() && c.try_wait().is_some());
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the orphan PTY never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
        let pruned = engine.prune_exited_ptys();
        assert!(
            pruned.iter().any(|p| p.id == "tab-orphan"),
            "the orphan must actually be pruned for this test to say anything"
        );
        assert!(
            engine.failed_tab_runs.is_empty(),
            "an orphan PTY's bad exit leaves no entry behind"
        );
    }

    /// And an orphan gets no refused-resume warning either, however its run
    /// started. There is no agent left to name, so the label is a bare tab id
    /// and the sentence would be about nothing the user can act on.
    #[test]
    fn prune_carries_no_refusal_for_an_orphan_pty() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.providers.insert(
            TabId::new("tab-orphan"),
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), format!("printf '{REFUSAL_ROWS}'; exit 1")],
                worktree.path(),
                24,
                80,
                1000,
                &[],
            )
            .expect("spawn sh"),
        );
        engine.note_resume_launch(&TabId::new("tab-orphan"));

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "tab-orphan") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "the orphan PTY never exited");
            sleep(Duration::from_millis(20));
        };
        let orphan = pruned
            .iter()
            .find(|p| p.id == "tab-orphan")
            .expect("the orphan pruned");
        assert!(
            orphan.refused_resume_excerpt.is_none(),
            "with no session behind it there is no agent to warn about"
        );
    }

    /// The slot tab's row survives its own clean exit.
    ///
    /// Every tab is an `agent_tabs` row now, the slot tab included, so the
    /// clean-exit rule that deletes an extra tab's row would delete the row the
    /// session points at and leave the agent with a dangling slot. The slot tab
    /// detaches instead: its process is gone, its row and its slot are not.
    #[test]
    fn prune_keeps_the_slot_tabs_row_when_it_exits_cleanly() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine.providers.insert(
            slot.clone(),
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), "exit 0".to_string()],
                worktree.path(),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh"),
        );

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let done = engine
                .providers
                .get_mut(slot.as_ref_id())
                .is_some_and(|c| c.is_exited() && c.try_wait().is_some());
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the slot tab's PTY never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
        let pruned = engine.prune_exited_ptys();

        let entry = pruned
            .iter()
            .find(|p| p.id == slot.as_str())
            .expect("the slot tab pruned");
        assert!(
            !entry.tab_closed,
            "a clean exit of the slot tab must not close its row"
        );
        assert_eq!(
            engine.session_store.count_agent_tabs("s1").unwrap(),
            1,
            "the slot row survives, so the agent still has a first tab to point at"
        );
        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Detached,
            "a clean exit of the last live tab detaches the agent instead"
        );
    }

    /// Every reason a cleanly exited tab keeps its row, including the one the
    /// resume-fallback sweep depends on: a refused resume is left here rather
    /// than relaunched precisely so the provider's own words stay readable on
    /// that dormant screen, and closing the row would throw them away.
    #[test]
    fn a_refused_resume_keeps_its_row_like_a_run_that_ended_badly() {
        assert!(
            clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: false,
                exit_success: Some(true),
                ended_badly: false,
                refused_resume: false
            }),
            "an ordinary clean exit with a sibling to take the slot closes its row"
        );
        assert!(
            !clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: false,
                exit_success: Some(true),
                ended_badly: false,
                refused_resume: true
            }),
            "a refused resume is a diagnosis surface whoever else is running"
        );
        assert!(
            !clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: true,
                exit_success: Some(true),
                ended_badly: false,
                refused_resume: false
            }),
            "an agent always has a first tab, so its last one cannot close"
        );
        assert!(
            !clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: false,
                exit_success: Some(false),
                ended_badly: false,
                refused_resume: false
            }),
            "a non-zero exit keeps the screen that says so"
        );
        assert!(
            !clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: false,
                exit_success: Some(true),
                ended_badly: true,
                refused_resume: false
            }),
            "a run that ended badly keeps both the screen and the verdict"
        );
        assert!(
            !clean_exit_closes_tab_row(crate::engine::TabExit {
                is_only_tab: false,
                exit_success: None,
                ended_badly: false,
                refused_resume: false
            }),
            "an exit nobody read a status from is not a clean one"
        );
    }

    /// The sentence both surfaces say when an agent's last live tab exits, and
    /// the one part of it that is allowed to differ.
    #[test]
    fn a_detached_agents_notice_names_the_agent_and_quotes_a_refusal() {
        let mut pruned = PrunedPty {
            kind: PrunedPtyKind::Agent,
            id: "slot".to_string(),
            owner: None,
            agent_detached: true,
            label: "server-mode".to_string(),
            tab_closed: false,
            exit_success: Some(false),
            is_minimal: false,
            output_excerpt: String::new(),
            read_error: None,
            refused_resume_excerpt: None,
            closed_tab: None,
        };
        assert_eq!(
            detached_agent_notice(&pruned, "Press the reconnect key."),
            "Agent \"server-mode\" exited."
        );

        // The surface that also knows a companion terminal survived says so, on
        // the same head, so the two cannot word one exit two ways.
        assert_eq!(
            agent_exit_with_companion_notice(&pruned, "Press the reconnect key."),
            "Agent \"server-mode\" exited, and its companion terminal is still running. Press \
             the reconnect key."
        );

        pruned.refused_resume_excerpt = Some(vec!["No conversation to resume".to_string()]);
        let refusal = detached_agent_notice(&pruned, "Press the reconnect key.");
        assert!(refusal.contains("No conversation to resume"));
        assert!(
            refusal.ends_with("Press the reconnect key."),
            "the way back is the surface's own: {refusal}"
        );
        assert_eq!(
            agent_exit_with_companion_notice(&pruned, "Press the reconnect key."),
            refusal,
            "what the provider said wins; the terminal is beside the point there"
        );
    }

    /// Closing a terminal is destructive and the row leaving the sidebar is too
    /// small to stand in for the confirmation, so both surfaces say the same
    /// sentence and it names what went with the shell.
    #[test]
    fn a_closed_terminals_notice_names_it_and_what_stopped_with_it() {
        let notice = closed_terminal_notice("dev server");
        assert!(notice.starts_with("Closed terminal \"dev server\"."));
        assert!(notice.contains("Its shell has stopped"));
    }

    /// A closed row of one tab is confirmed as one closed terminal; a row of
    /// several says how many tabs went with the one it is named after.
    #[test]
    fn a_closed_terminal_rows_notice_counts_only_tabs_that_went_with_it() {
        assert_eq!(
            closed_terminal_row_notice("dev server", 1).message(),
            "Closed terminal \"dev server\". Its shell has stopped, so anything that was running \
             in it is gone."
        );
        assert_eq!(
            closed_terminal_row_notice("dev server", 2).message(),
            "Closed terminal \"dev server\" and its other tab. Their shells have \
             stopped, so anything that was running in them is gone."
        );
        assert!(
            closed_terminal_row_notice("dev server", 3)
                .message()
                .starts_with("Closed terminal \"dev server\" and its other 2 tabs.")
        );
    }

    /// The sentence both surfaces say about a closed tab, in both shapes: with
    /// one tab left the pane can only be showing it, and with siblings up the
    /// user may be looking at any of them, so nothing is claimed.
    #[test]
    fn a_closed_tabs_notice_names_the_agent_and_what_the_pane_shows() {
        let alone = ClosedTabExit {
            provider: "claude".to_string(),
            agent_label: "server-mode".to_string(),
            slot_provider: "codex".to_string(),
            tabs_remaining: 1,
        };
        assert_eq!(
            closed_tab_exit_notice(&alone),
            "Tab (claude) of agent \"server-mode\" exited cleanly and was closed; the pane now \
             shows its codex tab."
        );

        let with_siblings = ClosedTabExit {
            tabs_remaining: 2,
            ..alone
        };
        assert_eq!(
            closed_tab_exit_notice(&with_siblings),
            "Tab (claude) of agent \"server-mode\" exited cleanly and was closed."
        );
    }

    /// A clean exit of the SLOT tab while a sibling lives hands the slot to that
    /// sibling and closes the exited row, exactly as a user-initiated close
    /// does. Nothing about the survivor is re-keyed, and the agent stays up.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario walked in order on one engine, each step asserting on the state the previous step left"
    )]
    fn prune_promotes_the_sibling_when_the_slot_tab_exits_cleanly() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine.mark_session_status("s1", SessionStatus::Active);
        let sibling = sample_tab("t2", "s1", "codex", 1);
        engine
            .session_store
            .insert_agent_tab(&sibling)
            .expect("persist the sibling tab");
        engine.agent_tabs.insert(TabId::new("t2"), sibling);
        engine.providers.insert(
            TabId::new("t2"),
            PtyClient::spawn_with_env("cat", &[], worktree.path(), 24, 80, 1000, &[])
                .expect("spawn cat"),
        );
        engine.providers.insert(
            slot.clone(),
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), "exit 0".to_string()],
                worktree.path(),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh"),
        );
        // Somebody typed the provider's own quit command, so this is a
        // deliberate end rather than a provider that never came up.
        engine.note_pty_input(slot.as_str());

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let done = engine
                .providers
                .get_mut(slot.as_ref_id())
                .is_some_and(|c| c.is_exited() && c.try_wait().is_some());
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the slot tab's PTY never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
        let pruned = engine.prune_exited_ptys();

        let entry = pruned
            .iter()
            .find(|p| p.id == slot.as_str())
            .expect("the slot tab pruned");
        assert!(
            entry.tab_closed,
            "a clean exit of the slot tab closes its row once a sibling can take the slot"
        );
        assert!(
            !entry.agent_detached,
            "a live sibling keeps the agent attached"
        );
        let session = &engine.sessions[0];
        assert_eq!(
            session.slot_tab_id().as_str(),
            "t2",
            "the slot moves to the next tab in strip order"
        );
        assert_eq!(
            session.provider.as_str(),
            "codex",
            "the session's provider mirrors whichever tab holds the slot"
        );
        assert_eq!(
            session.status,
            SessionStatus::Active,
            "the agent stays up while its sibling tab runs"
        );
        assert!(
            !engine.agent_tabs.contains_key(TabIdRef::new("t2")),
            "the promoted tab is the slot now, so it must not ALSO be an extra"
        );
        assert!(
            engine.providers.contains_key(TabIdRef::new("t2")),
            "the promoted tab keeps its process; nothing is re-keyed"
        );
        assert_eq!(
            engine.tab_ids_for_session("s1"),
            vec![TabId::new("t2")],
            "the exited tab is gone from the strip"
        );
        assert_eq!(
            engine.session_store.count_agent_tabs("s1").unwrap(),
            1,
            "the exited row is deleted, so a restart comes back with one tab"
        );
        assert_eq!(
            engine.session_store.load_sessions().unwrap()[0].slot_tab_id,
            "t2",
            "the promotion is persisted"
        );
        assert_eq!(
            entry.closed_tab,
            Some(ClosedTabExit {
                provider: "claude".to_string(),
                agent_label: "s1-title".to_string(),
                slot_provider: "codex".to_string(),
                tabs_remaining: 1,
            }),
            "the notice is worded from the tab that went and the tab that took over"
        );
    }

    /// A dormant sibling is still a sibling: the slot moves to it and the row
    /// closes, and the agent detaches because the exit took its last live
    /// process. Both halves, because one gesture does both.
    #[test]
    fn prune_promotes_a_dormant_sibling_and_still_detaches_the_agent() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine.mark_session_status("s1", SessionStatus::Active);
        let sibling = sample_tab("t2", "s1", "codex", 1);
        engine
            .session_store
            .insert_agent_tab(&sibling)
            .expect("persist the sibling tab");
        engine.agent_tabs.insert(TabId::new("t2"), sibling);
        engine.providers.insert(
            slot.clone(),
            PtyClient::spawn_with_env(
                "sh",
                &["-c".to_string(), "exit 0".to_string()],
                worktree.path(),
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh"),
        );
        engine.note_pty_input(slot.as_str());

        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let done = engine
                .providers
                .get_mut(slot.as_ref_id())
                .is_some_and(|c| c.is_exited() && c.try_wait().is_some());
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the slot tab's PTY never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
        let pruned = engine.prune_exited_ptys();

        let entry = pruned
            .iter()
            .find(|p| p.id == slot.as_str())
            .expect("the slot tab pruned");
        assert!(entry.tab_closed, "a dormant tab can take the slot");
        assert!(
            entry.agent_detached,
            "nothing of the agent is running any more"
        );
        assert_eq!(engine.sessions[0].slot_tab_id().as_str(), "t2");
        assert_eq!(engine.sessions[0].status, SessionStatus::Detached);
        assert!(
            !engine.sessions[0].desired_running,
            "a clean exit of the slot tab is the deliberate stop, so auto-reopen goes with it"
        );
    }

    /// The rapid-exit rule itself, without waiting out a real window.
    #[test]
    fn rapid_exit_ends_run_badly_only_for_a_brief_untyped_run() {
        assert!(
            rapid_exit_ends_run_badly(
                Some(Duration::from_millis(80)),
                crate::engine::RunUse::Untouched
            ),
            "a provider that came up and quit in under a second never came up"
        );
        assert!(
            !rapid_exit_ends_run_badly(Some(RAPID_EXIT_WINDOW), crate::engine::RunUse::Untouched),
            "the window is exclusive: a run that reached it is a run"
        );
        assert!(
            !rapid_exit_ends_run_badly(
                Some(Duration::from_secs(600)),
                crate::engine::RunUse::Untouched
            ),
            "a long session ending is just a session ending"
        );
        assert!(
            !rapid_exit_ends_run_badly(
                Some(Duration::from_millis(80)),
                crate::engine::RunUse::Used
            ),
            "a run somebody typed into came up; quitting it is what they typed"
        );
        assert!(
            !rapid_exit_ends_run_badly(None, crate::engine::RunUse::Untouched),
            "a run still in flight has no verdict to give"
        );
    }

    /// A launch that comes up and quits IMMEDIATELY records the tab's last run
    /// as failed even though it exited 0, so the next selection meets the
    /// diagnosis card instead of starting the same doomed run again. Without
    /// this the exit is invisible: nothing is marked, the surface drops the user
    /// back where they were, and the next click repeats the whole cycle.
    #[test]
    fn prune_records_a_failure_for_a_rapid_clean_exit() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine
            .providers
            .insert(slot.clone(), spawn_exit(worktree.path(), "0"));

        wait_for_exit(&mut engine, &slot);
        let pruned = engine.prune_exited_ptys();

        let entry = pruned
            .iter()
            .find(|p| p.id == slot.as_str())
            .expect("the tab must actually be pruned for this test to say anything");
        assert_eq!(
            entry.read_error, None,
            "a child that closed its own end reached a clean end of input, and \
             must not be reported as a read failure"
        );
        assert!(
            engine.tab_last_run_failed(slot.as_str()),
            "a provider that exited within the rapid-exit window without being \
             typed into must be recorded as a bad ending, whatever its status"
        );
    }

    /// One agent whose first tab runs whatever `spawn` starts in its worktree,
    /// for the rapid-exit tests. The worktree directory is returned so it
    /// outlives the run.
    fn engine_with_slot_running(
        spawn: impl FnOnce(&Path) -> PtyClient,
    ) -> (Engine, impl Sized, TempDir, TabId) {
        let (mut engine, tmp) = test_engine();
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        engine
            .providers
            .insert(slot.clone(), spawn(worktree.path()));
        (engine, tmp, worktree, slot)
    }

    /// The same instant exit, on a tab somebody typed into: that is a person
    /// quitting a CLI they were using, and it leaves a clean slate.
    #[test]
    fn prune_records_no_failure_when_a_rapid_exit_was_typed_into() {
        let (mut engine, _tmp, _worktree, slot) =
            engine_with_slot_running(|cwd| spawn_exit(cwd, "0"));
        engine.note_pty_input(slot.as_str());

        wait_for_exit(&mut engine, &slot);
        engine.prune_exited_ptys();

        assert!(
            !engine.tab_last_run_failed(slot.as_str()),
            "a run the user typed into came up, so quitting it is not a failure"
        );
    }

    /// A provider that waits for one line of input and then quits cleanly, the
    /// shape of a CLI that a macro sending `/exit` ends.
    fn spawn_quit_on_line(cwd: &Path) -> PtyClient {
        PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "read line; exit 0".to_string()],
            cwd,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn sh")
    }

    /// A macro is input somebody sent: a run a macro quit inside the window
    /// came up and was ended on purpose, so it leaves a clean slate exactly as
    /// typing does. The mark is torn down with the run, so the next run starts
    /// unused.
    #[test]
    fn prune_records_no_failure_when_a_macro_ended_a_rapid_run() {
        let (mut engine, _tmp, _worktree, slot) = engine_with_slot_running(spawn_quit_on_line);
        let payload = crate::macros::macro_payload_bytes("/exit\n");
        engine
            .providers
            .get(&slot)
            .expect("the live tab")
            .write_bytes(&payload)
            .expect("the macro reaches the live tab");
        engine.note_pty_used(slot.as_str(), &payload);
        assert!(
            !engine.pty_input.contains_key(slot.as_str()),
            "a macro marks the run as used without stamping the typing window"
        );

        wait_for_exit(&mut engine, &slot);
        engine.prune_exited_ptys();

        assert!(
            !engine.tab_last_run_failed(slot.as_str()),
            "a run a macro quit came up, so its brief end is not a failure"
        );
        assert!(
            !engine.pty_run_was_used(slot.as_str()),
            "the mark belongs to the run that ended, never to the next one"
        );
    }

    /// Traffic nobody caused is not use: a focus report the viewer sends on
    /// its own, and the emulator's answers to the child's terminal queries,
    /// which dux writes back without any surface's write path. A run that saw
    /// only those and was over in a blink still never came up.
    #[test]
    fn prune_records_a_failure_when_a_rapid_run_saw_only_automatic_traffic() {
        let (mut engine, _tmp, _worktree, slot) = engine_with_slot_running(|cwd| {
            PtyClient::spawn_with_env(
                "sh",
                &[
                    "-c".to_string(),
                    r"printf '\033[c\033[6n'; sleep 0.5; exit 0".to_string(),
                ],
                cwd,
                24,
                80,
                100,
                &[],
            )
            .expect("spawn sh")
        });
        engine.note_pty_write(slot.as_str(), b"\x1b[I");
        engine.note_pty_write(slot.as_str(), b"\x1b[O");

        wait_for_exit(&mut engine, &slot);
        engine.prune_exited_ptys();

        assert!(
            engine.tab_last_run_failed(slot.as_str()),
            "focus reports and query replies are not somebody using the run"
        );
    }

    /// A deliberate stop takes the provider out of `providers` before any prune
    /// can see it, so however briefly the agent ran, no verdict is recorded and
    /// the next selection starts it again.
    #[test]
    fn a_deliberate_stop_of_a_brand_new_provider_arms_nothing() {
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
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent and its first tab");
        let slot = session.slot_tab_id().to_owned();
        engine.sessions.push(session);
        // `cat` sits there until its input closes, so this one is stopped while
        // it is genuinely alive, seconds after launching.
        engine
            .providers
            .insert(slot.clone(), spawn_cat(worktree.path()));

        let outcome = engine.kill_tab_runtime(slot.as_str());
        assert!(outcome.killed, "the live provider must actually be killed");
        engine.prune_exited_ptys();

        assert!(
            !engine.tab_last_run_failed(slot.as_str()),
            "a stop the user asked for is not a run that ended badly"
        );
    }

    /// Spawn a shell that exits immediately with `code`.
    fn spawn_exit(cwd: &Path, code: &str) -> PtyClient {
        PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), format!("exit {code}")],
            cwd,
            24,
            80,
            100,
            &[],
        )
        .expect("spawn sh")
    }

    /// Block until both facts `prune_exited_ptys` waits for are in for `tab`, so
    /// a single prune must act on it. See `REAPED_DRAIN_GRACE` for why waiting
    /// on either one alone races.
    fn wait_for_exit(engine: &mut Engine, tab: &TabId) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let done = engine
                .providers
                .get_mut(tab.as_ref_id())
                .is_some_and(|c| c.is_exited() && c.try_wait().is_some());
            if done {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the PTY never reached end of input"
            );
            sleep(Duration::from_millis(20));
        }
    }

    /// The shape a refused resume has, and the near misses that are NOT one.
    /// The provider's words are the whole remedy, so the only question the
    /// engine answers is whether they are worth quoting as a refusal.
    ///
    /// The exit STATUS is deliberately not part of the shape. A CLI that finds
    /// no conversation to continue is as likely to say so and exit 0 as it is to
    /// exit non-zero, and a run that was over in a blink with words on screen
    /// and nobody typing into it is a refusal either way.
    #[test]
    fn a_brief_resume_that_left_words_on_screen_is_a_refused_resume() {
        let words = vec!["it is already running".to_string()];
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Resume,
                Some(Duration::from_millis(90)),
                crate::engine::RunUse::Untouched,
                &words
            ),
            Some(words.clone()),
            "a resume that printed why it would not resume and quit at once"
        );
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Fresh,
                Some(Duration::from_millis(90)),
                crate::engine::RunUse::Untouched,
                &words
            ),
            None,
            "a run that never asked to resume cannot have been refused one"
        );
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Resume,
                Some(Duration::from_secs(600)),
                crate::engine::RunUse::Untouched,
                &words
            ),
            None,
            "a resumed conversation that ran for ten minutes and ended is a session ending"
        );
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Resume,
                Some(Duration::from_millis(90)),
                crate::engine::RunUse::Used,
                &words
            ),
            None,
            "somebody typed into it, so it came up and they ended it"
        );
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Resume,
                None,
                crate::engine::RunUse::Untouched,
                &words
            ),
            None,
            "a run still in flight has not ended at all"
        );
        assert_eq!(
            refused_resume_excerpt(
                crate::model::ConversationStart::Resume,
                Some(Duration::from_millis(90)),
                crate::engine::RunUse::Untouched,
                &["   ".to_string()]
            ),
            None,
            "with nothing on screen there is nothing to quote, and the fresh-start \
             fallback owns that case anyway"
        );
    }

    /// End to end: the refusal's words ride out on the `PrunedPty`, off the same
    /// once-only screen read the tab's verdict takes.
    #[test]
    fn prune_carries_a_refused_resume_excerpt_for_a_resumed_run() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // A provider refusing to continue in words, which is what reaches this
        // path: the fallback sweep relaunches fresh only for a resume that left
        // nothing readable on screen, and this one left six rows of it.
        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), format!("printf '{REFUSAL_ROWS}'; exit 1")],
            worktree.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine.note_resume_launch(&TabId::new("s1-slot"));

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        };
        let agent = pruned
            .iter()
            .find(|p| p.id == "s1-slot")
            .expect("the slot tab pruned");
        let excerpt = agent
            .refused_resume_excerpt
            .as_ref()
            .expect("a resumed run that quit non-zero at once is a refused resume");
        let warning = crate::tab_verdict::refused_resume_warning(
            &agent.label,
            excerpt,
            "Open the agent to see the full output, or start a fresh session.",
        )
        .expect("the provider left words to quote");
        assert!(
            warning.contains("could not resume its previous session"),
            "got {warning:?}"
        );
        assert!(
            warning.contains("Use `agents` to attach to it."),
            "the provider's own remedy must be in the sentence, got {warning:?}"
        );
        assert!(
            !engine.resumed_tab_runs.contains(&TabId::new("s1-slot")),
            "the resume fact is torn down with the run it described"
        );
    }

    /// The same refusal, reported by a provider that says its piece and exits
    /// ZERO. The words reach the warning exactly as they do from a failing
    /// status, and the card still gets `RapidCleanExit`, whose whole point is
    /// that the status said nothing was wrong.
    #[test]
    fn a_refusal_that_exits_zero_reaches_the_warning_and_still_reads_as_a_rapid_clean_exit() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), format!("printf '{REFUSAL_ROWS}'; exit 0")],
            worktree.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine.note_resume_launch(&TabId::new("s1-slot"));

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        };
        let agent = pruned
            .iter()
            .find(|p| p.id == "s1-slot")
            .expect("the slot tab pruned");
        assert_eq!(
            agent.exit_success,
            Some(true),
            "the fixture must really exit 0, or this test proves nothing"
        );
        let excerpt = agent
            .refused_resume_excerpt
            .as_ref()
            .expect("a clean status is no reason to throw the refusal away");
        let warning = crate::tab_verdict::refused_resume_warning(
            &agent.label,
            excerpt,
            "Open the agent to see the full output, or start a fresh session.",
        )
        .expect("the provider left words to quote");
        assert!(
            warning.contains("could not resume its previous session"),
            "got {warning:?}"
        );
        assert_eq!(
            engine
                .tab_run_verdict("s1-slot")
                .map(|verdict| verdict.ending.clone()),
            Some(TabRunEnding::RapidCleanExit),
            "the card's own reading of a clean exit in a blink is unchanged"
        );
    }

    /// The same run, launched WITHOUT a resume, keeps the ordinary exit wording:
    /// nothing about it says anything about a previous session.
    #[test]
    fn prune_carries_no_refusal_for_a_fresh_run_that_crashed() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "printf 'boom\\n'; exit 1".to_string()],
            worktree.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        };
        let agent = pruned
            .iter()
            .find(|p| p.id == "s1-slot")
            .expect("the slot tab pruned");
        assert!(
            agent.refused_resume_excerpt.is_none(),
            "a fresh launch has no previous session to have been refused"
        );
    }

    #[test]
    fn prune_carries_exit_success_and_minimal_output_excerpt() {
        // The TUI's exit-status message needs the reaped exit-success plus a
        // minimal-output excerpt, and both must ride out on the PrunedPty (the
        // reap consumes `try_wait` once, so a second surface can't re-read them).
        // A crashing agent that printed a short line is the canonical shape.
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // Print one short line, then exit non-zero: minimal output + a crash.
        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "printf 'boom\\n'; exit 3".to_string()],
            worktree.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break pruned;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        };

        let agent = pruned
            .iter()
            .find(|p| p.id == "s1-slot")
            .expect("the slot tab pruned");
        assert_eq!(
            agent.exit_success,
            Some(false),
            "a non-zero exit must be carried as exit_success = Some(false)"
        );
        assert!(
            agent.is_minimal,
            "a one-line-then-exit agent has minimal output"
        );
        assert!(
            agent.output_excerpt.contains("boom"),
            "the captured excerpt must carry the agent's final output, got {:?}",
            agent.output_excerpt
        );

        // And the same prune moment records the tab's VERDICT: the status the
        // card prints, and the tail of the screen the provider left behind. The
        // excerpt can only be read while the client is alive, so if it is not
        // taken here it can never be taken at all.
        let verdict = engine
            .tab_run_verdict("s1-slot")
            .expect("a non-zero exit records a verdict");
        assert_eq!(
            verdict.ending,
            TabRunEnding::ExitedWithStatus { status: 3 },
            "the card says the number, and \"non-zero\" is not a number"
        );
        assert!(
            verdict.excerpt.iter().any(|line| line.contains("boom")),
            "the verdict carries the run's last visible lines, got {:?}",
            verdict.excerpt
        );
        assert!(
            verdict.excerpt.len() <= crate::tab_verdict::VERDICT_EXCERPT_MAX_LINES,
            "the excerpt is capped"
        );
    }

    /// Engine + project + session `s1` rooted at a scratch worktree, with an
    /// agent PTY in the exact state the excerpt race lives in: the child has
    /// EXITED and is reapable, but a surviving GRANDCHILD still holds the PTY
    /// slave open, so the reader thread never sees EOF and `is_exited()` stays
    /// false. `trap '' HUP` is what makes the grandchild survive: when the
    /// session leader (`sh`) exits, the kernel hangs up the controlling terminal
    /// and SIGHUPs its foreground process group, which would otherwise take the
    /// background job with it. The trailing `:` keeps the shell from
    /// exec-optimizing the subshell away, which would drop the ignored
    /// disposition. This holds the racy state open indefinitely instead of for
    /// the microseconds CI hits, so the tests below can pin it without racing.
    ///
    /// Returns once the child is reaped, and ASSERTS the premise, so a shell
    /// that behaved differently fails loudly rather than passing vacuously.
    // Linux only: macOS revokes a terminal when its session leader exits, so
    // no grandchild can hold it open and the reader reaches end of input with
    // the reap. The prune policy is covered on macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    fn engine_with_reaped_but_undrained_agent(
        worktree: &Path,
    ) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", worktree.to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = PtyClient::spawn_with_env(
            "sh",
            &[
                "-c".to_string(),
                // The parent must not exit until the trap is actually installed,
                // or the SIGHUP wins the race and takes the grandchild with it.
                // The ready file is the handshake; it is written from inside the
                // subshell, after the trap.
                "(trap '' HUP; : > .grandchild-ready; sleep 30; :) & \
                 while [ ! -f .grandchild-ready ]; do sleep 0.01; done; exit 3"
                    .to_string(),
            ],
            worktree,
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let client = engine
                .providers
                .get_mut(TabIdRef::new("s1-slot"))
                .expect("provider");
            if client.try_wait().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "the child never exited");
            sleep(Duration::from_millis(5));
        }
        assert!(
            !engine.providers[TabIdRef::new("s1-slot")].is_exited(),
            "premise: the grandchild must still hold the PTY read side open, so \
             the reader has NOT reached EOF; without that this test proves nothing"
        );
        (engine, tmp)
    }

    /// The invariant behind the flaky excerpt test above, pinned without racing.
    /// `try_wait` reaps the child the instant it dies, but the terminal buffer is
    /// only complete once the READER thread reaches EOF on the PTY read side.
    /// Pruning on the reap alone captures `visible_text_excerpt` off a buffer the
    /// reader has not finished filling, and because `try_wait` yields the status
    /// exactly once there is no second chance to capture it later, so a crashed
    /// agent gets reported with an EMPTY excerpt, losing the very diagnostic the
    /// message exists to show.
    // Linux only: macOS revokes a terminal when its session leader exits, so
    // no grandchild can hold it open and the reader reaches end of input with
    // the reap. The prune policy is covered on macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_defers_a_reaped_child_until_its_reader_has_drained() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        let (mut engine, _tmp) = engine_with_reaped_but_undrained_agent(worktree.path());

        // Comfortably inside the drain grace, measured from the reap the fixture
        // already observed: the reader can never reach EOF here, so every pass in
        // this window must hold off.
        let reaped_at = engine.providers[TabIdRef::new("s1-slot")]
            .reaped_at()
            .expect("reaped");
        while reaped_at.elapsed() < REAPED_DRAIN_GRACE / 2 {
            let pruned = engine.prune_exited_ptys();
            assert!(
                pruned.is_empty(),
                "a reaped child whose reader has not reached EOF must not be pruned \
                 yet (its excerpt would be captured off an undrained buffer), got {pruned:?}"
            );
            sleep(Duration::from_millis(10));
        }
    }

    /// The bound on that deferral: a PTY whose read side is held open by a
    /// surviving grandchild never reaches EOF, so waiting for EOF alone would
    /// leak the provider forever. That is precisely why the reap arm of the
    /// prune condition exists and cannot simply be deleted. Once
    /// `REAPED_DRAIN_GRACE` has elapsed since the reap, prune takes it anyway,
    /// carrying the exit status cached at reap time.
    // Linux only: macOS revokes a terminal when its session leader exits, so
    // no grandchild can hold it open and the reader reaches end of input with
    // the reap. The prune policy is covered on macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_takes_a_never_draining_pty_once_the_drain_grace_expires() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        let (mut engine, _tmp) = engine_with_reaped_but_undrained_agent(worktree.path());
        let reaped_at = engine.providers[TabIdRef::new("s1-slot")]
            .reaped_at()
            .expect("reaped");

        let deadline = Instant::now() + Duration::from_secs(10);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if let Some(entry) = pruned.into_iter().find(|p| p.id == "s1-slot") {
                break entry;
            }
            assert!(
                Instant::now() < deadline,
                "a PTY held open by a grandchild must still be pruned once the \
                 drain grace expires, or it would linger forever"
            );
            sleep(Duration::from_millis(10));
        };

        assert!(
            reaped_at.elapsed() >= REAPED_DRAIN_GRACE,
            "the prune must have waited out the drain grace, not fired on the reap"
        );
        assert_eq!(
            pruned.exit_success,
            Some(false),
            "the status cached at reap time must survive the deferral (the raw \
             try_wait yields it exactly once)"
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the never-draining provider must be gone from the engine"
        );
    }

    /// Engine + project + session `s1` with an agent PTY keyed `tab_id` in the
    /// MIRROR IMAGE of `engine_with_reaped_but_undrained_agent`: the reader HAS
    /// reached EOF (so the terminal buffer is complete) while the child is still
    /// ALIVE, therefore unreapable, therefore of UNKNOWN exit status.
    ///
    /// `exec 0<&- 1>&- 2>&-` closes the shell's three PTY-slave descriptors while
    /// it keeps running, and `PtyClient::spawn` already dropped the parent's own
    /// slave handle, so the master read returns end of input immediately even
    /// though nothing has exited. `linger` then decides how long the child stays
    /// alive before exiting 0. That holds the window open for as long as the test
    /// needs, instead of the microseconds a real clean exit leaves between EOF
    /// and reapability, so the tests below pin it by construction rather than by
    /// racing.
    ///
    /// Returns once the reader has reached EOF, and ASSERTS both halves of the
    /// premise, so a shell that behaved differently fails loudly rather than
    /// passing vacuously.
    // Linux only: on macOS the reader reaches end of input only when the
    // session leader exits, even with every slave descriptor closed, so the
    // child cannot be kept running past it. The prune policy is covered on
    // macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    fn engine_with_drained_but_unreaped_agent(
        worktree: &Path,
        tab_id: &str,
        linger: &str,
    ) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", worktree.to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = PtyClient::spawn_with_env(
            "sh",
            &[
                "-c".to_string(),
                format!("exec 0<&- 1>&- 2>&-; sleep {linger}; exit 0"),
            ],
            worktree,
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new(tab_id), client);

        let deadline = Instant::now() + Duration::from_secs(5);
        // A 1ms poll keeps the observation as close to the EOF as possible, so
        // the shortest `linger` a caller can usefully pick stays generous.
        while !engine.providers[TabIdRef::new(tab_id)].is_exited() {
            assert!(
                Instant::now() < deadline,
                "the reader never reached end of input"
            );
            sleep(Duration::from_millis(1));
        }
        assert!(
            engine
                .providers
                .get_mut(TabIdRef::new(tab_id))
                .expect("provider")
                .try_wait()
                .is_none(),
            "premise: the child must still be RUNNING (unreapable, so its exit \
             status is unknown) while its reader is already at end of input; \
             without that this test proves nothing"
        );
        (engine, tmp)
    }

    /// End of input alone must not prune, because it does not carry the exit
    /// STATUS. The reader can EOF before the child is reapable (the kernel closes
    /// the descriptors in `do_exit` before it makes the task waitable), and in
    /// that window `try_wait` is `None`. Pruning there throws away the status
    /// permanently, and every decision keyed on it silently takes its unknown
    /// branch: `clean_exit_closes_tab_row` cannot fire, so a tab that exited
    /// cleanly keeps a dead row.
    // Linux only: on macOS the reader reaches end of input only when the
    // session leader exits, even with every slave descriptor closed, so the
    // child cannot be kept running past it. The prune policy is covered on
    // macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_defers_a_drained_child_until_its_exit_status_is_known() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        let (mut engine, _tmp) =
            engine_with_drained_but_unreaped_agent(worktree.path(), "s1-slot", "5");

        // Comfortably inside the grace, measured from the EOF the fixture already
        // observed: the child cannot exit here, so every pass must hold off.
        let eof_at = engine.providers[TabIdRef::new("s1-slot")]
            .exited_at()
            .expect("EOF stamped");
        while eof_at.elapsed() < REAPED_DRAIN_GRACE / 2 {
            let pruned = engine.prune_exited_ptys();
            assert!(
                pruned.is_empty(),
                "a drained child whose exit status is still unknown must not be \
                 pruned yet (the status would be lost for good), got {pruned:?}"
            );
            sleep(Duration::from_millis(10));
        }
    }

    /// The bound on THAT deferral. A child that closes its descriptors and keeps
    /// running reaches EOF and is never reaped, so waiting for the status alone
    /// would leak the provider forever. The grace is the safety valve in both
    /// directions: once it expires, prune takes the PTY with the status still
    /// unknown.
    // Linux only: on macOS the reader reaches end of input only when the
    // session leader exits, even with every slave descriptor closed, so the
    // child cannot be kept running past it. The prune policy is covered on
    // macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_takes_a_never_reaped_child_once_the_drain_grace_expires() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        let (mut engine, _tmp) =
            engine_with_drained_but_unreaped_agent(worktree.path(), "s1-slot", "30");
        let eof_at = engine.providers[TabIdRef::new("s1-slot")]
            .exited_at()
            .expect("EOF stamped");

        let deadline = Instant::now() + Duration::from_secs(10);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if let Some(entry) = pruned.into_iter().find(|p| p.id == "s1-slot") {
                break entry;
            }
            assert!(
                Instant::now() < deadline,
                "a PTY whose child EOFs and never exits must still be pruned once \
                 the grace expires, or it would linger forever"
            );
            sleep(Duration::from_millis(10));
        };

        assert!(
            eof_at.elapsed() >= REAPED_DRAIN_GRACE,
            "the prune must have waited out the grace, not fired on the bare EOF"
        );
        assert_eq!(
            pruned.exit_success, None,
            "the status genuinely is unknown here, and the valve reports it as such"
        );
        assert!(
            !engine.providers.contains_key(TabIdRef::new("s1-slot")),
            "the never-reaped provider must be gone from the engine"
        );
    }

    /// The user-visible payoff, and the shape of the failure that surfaced this:
    /// an extra tab whose CLI exits cleanly must have its row closed. Its child
    /// reaches EOF a moment before it becomes reapable, so a prune that fires on
    /// the bare EOF records `exit_success: None`, `clean_exit_closes_tab_row`
    /// takes its unknown branch, and the user is left with a dormant tab that
    /// should have closed itself.
    // Linux only: on macOS the reader reaches end of input only when the
    // session leader exits, even with every slave descriptor closed, so the
    // child cannot be kept running past it. The prune policy is covered on
    // macOS by
    // `agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock`.
    #[cfg(target_os = "linux")]
    #[test]
    fn prune_waits_for_the_status_so_a_clean_extra_tab_exit_closes_its_row() {
        let worktree = tempfile::tempdir().expect("worktree dir");
        // 100ms: long enough that the fixture reliably observes EOF while the
        // child is still alive (it polls at 1ms), and short enough that the reap
        // lands well inside `REAPED_DRAIN_GRACE`, so this exercises the
        // status-arrives path rather than the expiry valve.
        let (mut engine, _tmp) =
            engine_with_drained_but_unreaped_agent(worktree.path(), "tab-x", "0.1");
        engine
            .agent_tabs
            .insert(TabId::new("tab-x"), sample_tab("tab-x", "s1", "claude", 1));
        // This test is about the STATUS arriving in time, so it stamps the input
        // that a deliberate /exit would have left: without it the fixture's
        // fraction-of-a-second run is a rapid exit, which keeps the row for its
        // own separate reason and would pass this assertion for the wrong one.
        engine.note_pty_input("tab-x");

        let deadline = Instant::now() + Duration::from_secs(5);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if let Some(entry) = pruned.into_iter().find(|p| p.id == "tab-x") {
                break entry;
            }
            assert!(Instant::now() < deadline, "the tab PTY was never pruned");
            sleep(Duration::from_millis(5));
        };

        assert_eq!(
            pruned.exit_success,
            Some(true),
            "the prune must carry the child's real exit status, not the unknown \
             it has while the child is still being reaped"
        );
        assert!(
            pruned.tab_closed,
            "a clean extra-tab exit must close the tab row"
        );
        assert!(
            !engine.agent_tabs.contains_key(TabIdRef::new("tab-x")),
            "the cleanly-exited tab's row must be gone"
        );
    }

    /// The policy in isolation, with no PTY at all: both facts prune immediately,
    /// either one alone waits, and either clock running past the grace takes the
    /// PTY anyway.
    #[test]
    fn agent_pty_ready_to_prune_wants_both_facts_and_falls_back_to_either_clock() {
        let inside = Some(
            REAPED_DRAIN_GRACE
                .checked_sub(Duration::from_millis(1))
                .expect("the drain grace is longer than a millisecond"),
        );
        let expired = Some(REAPED_DRAIN_GRACE);

        assert!(
            !agent_pty_ready_to_prune(None, None, None),
            "a live child is not ready to prune"
        );
        assert!(
            agent_pty_ready_to_prune(Some(true), Some(Duration::ZERO), Some(Duration::ZERO)),
            "a drained buffer AND a known status is the whole condition: prune now"
        );
        assert!(
            !agent_pty_ready_to_prune(None, Some(Duration::ZERO), None),
            "end of input without a status must wait: pruning here loses the exit \
             status for good, and a clean exit stops closing its tab row"
        );
        assert!(
            !agent_pty_ready_to_prune(Some(true), None, Some(Duration::ZERO)),
            "a just-reaped child whose reader is still going must wait"
        );
        assert!(
            !agent_pty_ready_to_prune(None, inside, None),
            "still inside the grace, measured from end of input"
        );
        assert!(
            !agent_pty_ready_to_prune(Some(true), None, inside),
            "still inside the grace, measured from the reap"
        );
        assert!(
            agent_pty_ready_to_prune(None, expired, None),
            "the grace bounds a child that EOFs and is never reaped: at it, prune"
        );
        assert!(
            agent_pty_ready_to_prune(Some(true), None, expired),
            "the grace bounds a reader held open by a grandchild: at it, prune"
        );
    }

    #[test]
    fn prune_carries_clean_exit_success_and_terminal_has_no_message_fields() {
        // A clean exit reports Some(true); a companion terminal never carries
        // the agent exit-message fields (its exit has no status copy).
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        // Clean-exiting agent (cat exits 0 on EOF).
        let client = spawn_cat(worktree.path());
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine
            .providers
            .get_mut(TabIdRef::new("s1-slot"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();

        // A companion terminal that will also EOF-exit.
        let (terminal_id, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        engine
            .companion_terminals
            .get(&terminal_id)
            .unwrap()
            .client
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut agent_seen = None;
        let mut terminal_seen = None;
        while Instant::now() < deadline && (agent_seen.is_none() || terminal_seen.is_none()) {
            for p in engine.prune_exited_ptys() {
                if p.id == "s1-slot" {
                    agent_seen = Some(p);
                } else if p.id == terminal_id {
                    terminal_seen = Some(p);
                }
            }
            if agent_seen.is_none() || terminal_seen.is_none() {
                sleep(Duration::from_millis(50));
            }
        }

        let agent = agent_seen.expect("agent pruned");
        assert_eq!(
            agent.exit_success,
            Some(true),
            "a clean exit must carry exit_success = Some(true)"
        );
        let terminal = terminal_seen.expect("terminal pruned");
        assert_eq!(terminal.exit_success, None);
        assert!(!terminal.is_minimal);
        assert_eq!(terminal.output_excerpt, "");
    }

    #[test]
    fn prune_removes_exited_companion_terminal() {
        let (mut engine, _tmp) = test_engine();

        // A real worktree directory the PTY can `cwd` into.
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
        engine.sessions.push(session);

        // `cat` echoes stdin and exits on EOF: a safe stand-in terminal.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (terminal_id, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        assert_eq!(terminal_id, "term-1");
        assert!(engine.companion_terminals.contains_key("term-1"));

        // Ctrl-d (EOF) in canonical mode causes `cat` to exit.
        engine
            .companion_terminals
            .get("term-1")
            .unwrap()
            .client
            .write_bytes(b"\x04")
            .unwrap();

        // Poll until the prune detects the exit (or the terminal is gone).
        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if !pruned.is_empty() || !engine.companion_terminals.contains_key("term-1") {
                break pruned;
            }
            assert!(
                Instant::now() < deadline,
                "companion terminal never reported exit"
            );
            sleep(Duration::from_millis(50));
        };

        assert!(
            pruned
                .iter()
                .any(|p| p.kind == PrunedPtyKind::Terminal && p.id == "term-1"),
            "expected a pruned terminal entry for term-1, got {pruned:?}"
        );
        assert!(
            !engine.companion_terminals.contains_key("term-1"),
            "term-1 should have been removed from companion_terminals"
        );
    }

    #[test]
    fn prune_clears_desired_running_on_clean_exit() {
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
        session.desired_running = true;
        // Store the session so `mark_*` persists cleanly.
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // A clean-exiting agent provider (cat exits 0 on EOF).
        let client = spawn_cat(worktree.path());
        engine.providers.insert(TabId::new("s1-slot"), client);
        // The activity and input stamps must die with the provider: a
        // long-running server would otherwise leak one entry per exited agent.
        engine
            .pty_activity
            .insert("s1-slot".to_string(), Instant::now());
        engine
            .pty_input
            .insert("s1-slot".to_string(), Instant::now());

        // Ctrl-d (EOF) makes cat exit with status 0.
        engine
            .providers
            .get_mut(TabIdRef::new("s1-slot"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        }

        let session = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert!(
            !session.desired_running,
            "a clean exit should clear desired_running"
        );
        assert_eq!(session.status, SessionStatus::Detached);
        assert!(
            !engine.pty_activity.contains_key("s1-slot"),
            "pruning an exited agent must clear its activity stamp"
        );
        assert!(
            !engine.pty_input.contains_key("s1-slot"),
            "pruning an exited agent must clear its input stamp"
        );
    }

    #[test]
    fn prune_fires_a_pr_recheck_when_the_agent_exits() {
        // The shared exit handling (used by the web) must re-check the agent's PR
        // the moment it exits, because an exit commonly follows a merge and the
        // badge would otherwise stay stale until the next background sync.
        let (mut engine, _tmp) = test_engine();
        engine.github_integration_enabled = true;
        engine.gh_status = crate::model::GhStatus::Available;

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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        let client = spawn_cat(worktree.path());
        engine.providers.insert(TabId::new("s1-slot"), client);
        engine
            .providers
            .get_mut(TabIdRef::new("s1-slot"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        }

        assert!(
            engine.pr_last_checked.contains_key("s1"),
            "an agent exit must trigger a PR re-check (the debounce stamp proves it fired)",
        );
    }

    #[test]
    fn prune_keeps_desired_running_on_nonclean_exit() {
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
        session.desired_running = true;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // A provider that exits non-zero immediately.
        let client = PtyClient::spawn_with_env(
            "sh",
            &["-c".to_string(), "exit 1".to_string()],
            worktree.path(),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sh");
        engine.providers.insert(TabId::new("s1-slot"), client);

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let pruned = engine.prune_exited_ptys();
            if pruned.iter().any(|p| p.id == "s1-slot") {
                break;
            }
            assert!(Instant::now() < deadline, "agent provider never exited");
            sleep(Duration::from_millis(50));
        }

        let session = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert!(
            session.desired_running,
            "a non-clean exit should leave desired_running set"
        );
        assert_eq!(session.status, SessionStatus::Detached);
    }

    /// Engine with the global auto-reopen switch ON and one session that meets
    /// EVERY eligibility condition: `desired_running`, per-agent auto-reopen on,
    /// a worktree that exists on disk (the tempdir), a project with no opt-out,
    /// and a resume-capable provider (claude). Each matrix test flips exactly
    /// one condition off and asserts the candidate disappears.
    fn auto_reopen_fixture() -> (Engine, crate::test_scratch::ScratchDir, tempfile::TempDir) {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        let mut session = sample_session("s1", "p1", "b1");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        session.desired_running = true;
        session.auto_reopen_enabled = true;
        engine.sessions.push(session);
        (engine, tmp, worktree)
    }

    fn candidate_ids(engine: &Engine) -> Vec<String> {
        engine
            .auto_reopen_candidates()
            .into_iter()
            .map(|s| s.id)
            .collect()
    }

    #[test]
    fn auto_reopen_candidates_returns_a_fully_eligible_session() {
        let (engine, _tmp, _worktree) = auto_reopen_fixture();
        assert_eq!(candidate_ids(&engine), vec!["s1".to_string()]);
    }

    #[test]
    fn auto_reopen_candidates_empty_when_the_global_switch_is_off() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        engine.config.ui.auto_reopen_agents = false;
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn auto_reopen_candidates_skip_a_session_without_desired_running() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        engine.sessions[0].desired_running = false;
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn auto_reopen_candidates_skip_a_session_that_opted_out() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        engine.sessions[0].auto_reopen_enabled = false;
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn auto_reopen_candidates_skip_a_session_whose_worktree_vanished() {
        let (mut engine, _tmp, worktree) = auto_reopen_fixture();
        engine.sessions[0]
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree
            .path()
            .join("does-not-exist")
            .to_string_lossy()
            .to_string();
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn auto_reopen_candidates_skip_a_project_that_opted_out() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        engine.projects[0].auto_reopen_agents = Some(false);
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn auto_reopen_candidates_skip_a_provider_without_session_resume() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        // Copilot ships with `resume_args: None` (excluded from resume by
        // design), so it can never auto-reopen.
        engine.sessions[0].provider = crate::model::ProviderKind::new("copilot");
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    /// A restored standalone agent's folder is classified at STARTUP, not only
    /// when its changes panel opens.
    ///
    /// The reason is not the panel: an unprobed folder reads as Indeterminate,
    /// which fails CLOSED for mutations and for the upload directory's
    /// gitignore seed. Waiting for the panel would leave a file dropped before
    /// then unseeded in a folder git can see, and dux never goes back to clean
    /// a folder up.
    #[test]
    fn restoring_sessions_classifies_every_standalone_folder() {
        let (mut engine, tmp) = test_engine();
        let repo = tempfile::tempdir().expect("repo");
        init_repo_at(repo.path());
        let plain = tempfile::tempdir().expect("plain");
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa-repo",
                repo.path().to_string_lossy().as_ref(),
            ));
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa-plain",
                plain.path().to_string_lossy().as_ref(),
            ));
        // A managed agent is probed too, but only for existence: its worktree
        // is a repository by construction and the one thing that can change is
        // whether the directory is still there.
        let managed_worktree = tmp.path().join("managed");
        std::fs::create_dir_all(&managed_worktree).expect("managed worktree");
        let mut managed = sample_session("s1", "p1", "b1");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = managed_worktree.to_string_lossy().into_owned();
        engine.sessions.push(managed);

        engine.normalize_restored_sessions();

        let mut seen = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while seen < 3 && Instant::now() < deadline {
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(500)) else {
                continue;
            };
            if matches!(
                event,
                crate::worker::WorkerEvent::FolderRepoStatusReady { .. }
            ) {
                seen += 1;
            }
            let _ = engine.process_worker_event(event);
        }
        assert_eq!(seen, 3, "one probe per agent, whatever kind it is");
        assert_eq!(
            engine.folder_repo_status("s1"),
            crate::git::FolderRepoStatus::WorkingRepo,
            "a managed working copy that is on disk stays a working repository"
        );
        assert_eq!(
            engine.folder_repo_status("sa-repo"),
            crate::git::FolderRepoStatus::WorkingRepo
        );
        assert_eq!(
            engine.folder_repo_status("sa-plain"),
            crate::git::FolderRepoStatus::NoRepo
        );
    }

    /// With the GitHub integration off and `gh` missing, a restored agent's
    /// repository is still read from its checkout's `origin`, so the agent
    /// list's search can find the agent by it. A standalone agent's folder is
    /// not read, even when it is a repository with an `origin`.
    ///
    /// The production read honours the user's git config, so the addresses
    /// use a `.invalid` host that no `insteadOf` rule on a real machine names.
    #[test]
    fn restoring_sessions_reads_each_checkouts_repository_without_github() {
        let (mut engine, tmp) = test_engine();
        engine.github_integration_enabled = false;
        engine.gh_status = crate::model::GhStatus::NotInstalled;
        let checkout = tmp.path().join("managed");
        std::fs::create_dir_all(&checkout).expect("managed worktree");
        init_repo_with_origin(&checkout, "git@forge.invalid:acme/infra.git");
        let mut managed = sample_session("s1", "p1", "b1");
        managed
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = checkout.to_string_lossy().into_owned();
        engine.sessions.push(managed);
        let folder = tempfile::tempdir().expect("folder");
        init_repo_with_origin(folder.path(), "https://forge.invalid/acme/other.git");
        engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "sa1",
                folder.path().to_string_lossy().as_ref(),
            ));

        engine.normalize_restored_sessions();

        // A standalone agent that were read would answer right behind the
        // managed one, so the pump keeps draining for a moment after it.
        let reads = pump_checkout_repository_reads(&mut engine, "s1");
        assert_eq!(reads, ["s1"], "only the managed agent's checkout is read");
        let repository = |id: &str| {
            engine
                .spine()
                .sessions
                .into_iter()
                .find(|s| s.id == id)
                .expect("agent in the view")
                .own_repository
        };
        assert_eq!(
            repository("s1"),
            Some(crate::viewmodel::RepositoryView {
                host: "forge.invalid".to_string(),
                owner_repo: "acme/infra".to_string(),
            })
        );
        assert_eq!(repository("sa1"), None);
    }

    /// Process worker events until the checkout read of `until` lands, then
    /// for a short grace more, and say whose checkouts were read.
    fn pump_checkout_repository_reads(engine: &mut Engine, until: &str) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut reads = Vec::new();
        let mut grace = None;
        while Instant::now() < deadline && grace.is_none_or(|end| Instant::now() < end) {
            let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(200)) else {
                continue;
            };
            if let crate::worker::WorkerEvent::CheckoutRepositoryRead { session_id, .. } = &event {
                if session_id == until {
                    grace = Some(Instant::now() + Duration::from_secs(1));
                }
                reads.push(session_id.clone());
            }
            let _ = engine.process_worker_event(event);
        }
        reads
    }

    fn init_repo_with_origin(path: &std::path::Path, origin: &str) {
        init_repo_at(path);
        let out = crate::git::test_support::git_command()
            .args(["remote", "add", "origin", origin])
            .current_dir(path)
            .output()
            .expect("git remote add");
        assert!(out.status.success(), "git remote add failed");
    }

    /// A recreated working copy has its repository read again.
    #[test]
    fn recreating_a_working_copy_reads_its_repository_again() {
        let (mut engine, tmp) = test_engine();
        let checkout = tmp.path().join("managed");
        std::fs::create_dir_all(&checkout).expect("managed worktree");
        init_repo_with_origin(&checkout, "git@forge.invalid:acme/infra.git");
        let mut session = sample_session("s1", "p1", "b1");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = checkout.to_string_lossy().into_owned();
        engine.sessions.push(session);

        engine.process_worker_event(crate::worker::WorkerEvent::WorkingCopyRecreated {
            session_id: "s1".to_string(),
            outcome: Ok(crate::working_copy::RecreatedBranch::CheckedOut),
        });

        assert_eq!(pump_checkout_repository_reads(&mut engine, "s1"), ["s1"]);
        assert_eq!(
            engine
                .search_repository("s1")
                .map(|r| r.owner_repo.as_str()),
            Some("acme/infra")
        );
    }

    /// A newly created agent has its repository read when its launch lands.
    #[test]
    fn creating_an_agent_reads_its_repository() {
        let (mut engine, tmp) = test_engine();
        engine.projects.push(sample_project("p1", "/tmp/p1"));
        let checkout = tmp.path().join("managed");
        std::fs::create_dir_all(&checkout).expect("managed worktree");
        init_repo_with_origin(&checkout, "git@forge.invalid:acme/infra.git");
        let mut session = sample_session("s1", "p1", "b1");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = checkout.to_string_lossy().into_owned();
        let client = crate::pty::PtyClient::spawn_with_env("cat", &[], &checkout, 24, 80, 100, &[])
            .expect("a pty running cat");

        engine.process_agent_launch_ready(crate::worker::AgentLaunchReadyData {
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
                    status_message: crate::status_text::StatusText::default(),
                    status_warns: false,
                    status_notes: None,
                    pull_request_pin: None,
                    repo_path: "/tmp/p1".to_string(),
                    owns_worktree: false,
                    startup_result: None,
                    status_op_id: "create-op".to_string(),
                },
                wants_fullscreen: false,
                status_quiet: crate::statusline::QuietSurfaces::LOUD,
            },
            client,
        });

        assert_eq!(pump_checkout_repository_reads(&mut engine, "s1"), ["s1"]);
        assert_eq!(
            engine
                .search_repository("s1")
                .map(|r| r.owner_repo.as_str()),
            Some("acme/infra")
        );
    }

    fn init_repo_at(path: &std::path::Path) {
        let out = crate::git::test_support::git_command()
            .args(["init"])
            .current_dir(path)
            .output()
            .expect("git init");
        assert!(out.status.success(), "git init failed");
    }

    /// A standalone agent belongs to no project, so the project consult must
    /// not happen at all for it. `project_allows_auto_reopen` fails OPEN on an
    /// unknown project, so a faked empty project id would sail through and hide
    /// the fact that the question was never answered deliberately. The
    /// structural switch is what this pins: folder exists, provider can resume,
    /// no project consult.
    fn standalone_auto_reopen_fixture()
    -> (Engine, crate::test_scratch::ScratchDir, tempfile::TempDir) {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let folder = tempfile::tempdir().expect("folder");
        let mut session = crate::engine::test_support::sample_standalone_session(
            "sa1",
            &folder.path().to_string_lossy(),
        );
        session.desired_running = true;
        session.auto_reopen_enabled = true;
        engine.sessions.push(session);
        (engine, tmp, folder)
    }

    #[test]
    fn a_standalone_agent_auto_reopens_without_consulting_any_project() {
        let (engine, _tmp, _folder) = standalone_auto_reopen_fixture();
        assert_eq!(candidate_ids(&engine), vec!["sa1".to_string()]);
    }

    /// The one project-shaped opt-out that could plausibly leak in: a project
    /// that opted out must not silence an agent that has nothing to do with it.
    #[test]
    fn a_project_opt_out_cannot_silence_a_standalone_agent() {
        let (mut engine, _tmp, folder) = standalone_auto_reopen_fixture();
        engine.projects.push(sample_project(
            "p1",
            folder.path().to_string_lossy().as_ref(),
        ));
        engine.projects[0].auto_reopen_agents = Some(false);
        assert_eq!(candidate_ids(&engine), vec!["sa1".to_string()]);
    }

    #[test]
    fn a_standalone_agent_whose_folder_vanished_is_not_a_candidate() {
        let (mut engine, _tmp, folder) = standalone_auto_reopen_fixture();
        let gone = folder.path().join("no-such-directory");
        engine.sessions[0].workspace = crate::model::AgentWorkspace::Folder(
            crate::model::FolderWorkspace::chosen(gone.to_string_lossy().to_string()),
        );
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    #[test]
    fn a_standalone_agent_on_a_provider_that_cannot_resume_is_not_a_candidate() {
        let (mut engine, _tmp, _folder) = standalone_auto_reopen_fixture();
        engine.sessions[0].provider = crate::model::ProviderKind::new("copilot");
        assert_eq!(candidate_ids(&engine), Vec::<String>::new());
    }

    /// The user-initiated kill teardown must clear `desired_running` when the
    /// kill detaches the agent (its last live tab is gone), so the startup
    /// auto-reopen pass does NOT relaunch an agent the user deliberately
    /// killed. Tied to the `auto_reopen_candidates` predicate: the killed
    /// agent must not appear among the candidates afterward.
    #[test]
    fn kill_tab_runtime_clears_desired_running_and_drops_the_auto_reopen_candidate() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        // Give the eligible session a live provider on its session-slot tab so
        // there is something to kill.
        let worktree = engine.sessions[0].directory().to_string();
        let client = spawn_cat(Path::new(&worktree));
        engine.providers.insert(TabId::new("s1-slot"), client);
        assert_eq!(candidate_ids(&engine), vec!["s1".to_string()]);

        let outcome = engine.kill_tab_runtime("s1-slot");
        assert!(outcome.killed, "the live provider was killed");
        assert!(
            outcome.detached,
            "the last live tab is gone, so it detached"
        );
        let session = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(session.status, SessionStatus::Detached);
        assert!(
            !session.desired_running,
            "a deliberate kill must clear the auto-reopen intent"
        );
        assert!(
            candidate_ids(&engine).is_empty(),
            "a killed agent must not be an auto-reopen candidate"
        );
        // Full teardown ran (the single-source clear), not just the provider drop.
        assert!(!engine.providers.contains_key(TabIdRef::new("s1-slot")));
    }

    /// Killing one of several live tabs does not detach the agent (a sibling
    /// stays live), so `desired_running` is left ALONE: the agent is still
    /// wanted running.
    #[test]
    fn kill_tab_runtime_keeps_desired_running_when_a_sibling_stays_live() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        let worktree = engine.sessions[0].directory().to_string();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(Path::new(&worktree)));
        // An extra tab, also live.
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "claude", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(Path::new(&worktree)));

        let outcome = engine.kill_tab_runtime("s1-slot");
        assert!(outcome.killed);
        assert!(!outcome.detached, "a live sibling keeps the agent attached");
        let session = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert!(
            session.desired_running,
            "an agent with a live tab is still wanted running"
        );
    }

    /// Closing an extra tab while a SIBLING has an in-flight launch must report
    /// `detached: false`. The core outcome uses `any_tab_active`, which is
    /// in-flight-aware; a `has_live_process` (`providers`-only) derivation
    /// misses the in-flight launch and wrongly reports the agent detached.
    #[test]
    fn close_tab_reports_not_detached_when_a_sibling_launch_is_in_flight() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        // Active so a wrongful detach is observable (sample_session defaults to
        // Detached, which would mask the mark).
        engine.sessions[0].status = SessionStatus::Active;
        // The extra tab we close.
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "claude", 1));
        engine
            .session_store
            .insert_agent_tab(engine.agent_tabs.get(TabIdRef::new("tab-2")).unwrap())
            .unwrap();
        // A sibling (the session-slot tab) is mid-launch: no provider yet, but an
        // in-flight AgentLaunch key. `has_live_process` would miss this.
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new(
            "s1-slot",
        )));

        let outcome = engine.close_tab("s1", "tab-2").expect("close ok");
        assert!(
            !outcome.detached,
            "a sibling with an in-flight launch keeps the agent attached"
        );
        assert_ne!(
            engine
                .sessions
                .iter()
                .find(|s| s.id == "s1")
                .unwrap()
                .status,
            SessionStatus::Detached,
            "the agent must not be marked detached while a launch is in flight"
        );
    }

    #[test]
    fn close_tab_reports_detached_when_it_was_the_last_live_tab() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "claude", 1));
        engine
            .session_store
            .insert_agent_tab(engine.agent_tabs.get(TabIdRef::new("tab-2")).unwrap())
            .unwrap();
        // Nothing else of s1 is live (no provider, no in-flight): closing this
        // tab leaves the agent with no live tab.
        let outcome = engine.close_tab("s1", "tab-2").expect("close ok");
        assert!(
            outcome.detached,
            "no live tab remains, so the agent detached"
        );
    }

    #[test]
    fn kill_tab_runtime_reports_not_killed_for_a_tab_with_no_live_provider() {
        let (mut engine, _tmp, _worktree) = auto_reopen_fixture();
        let outcome = engine.kill_tab_runtime("s1-slot");
        assert!(!outcome.killed, "no live provider means nothing was killed");
        assert!(!outcome.detached);
    }

    #[test]
    fn normalize_restored_sessions_marks_detached_and_exited() {
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));

        let mut present = sample_session("present", "p1", "here");
        present
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        present.status = SessionStatus::Active;
        engine.session_store.upsert_session(&present).unwrap();
        engine.sessions.push(present);

        let mut gone = sample_session("gone", "p1", "gone");
        gone.workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree
            .path()
            .join("does-not-exist")
            .to_string_lossy()
            .to_string();
        gone.status = SessionStatus::Active;
        engine.session_store.upsert_session(&gone).unwrap();
        engine.sessions.push(gone);

        engine.normalize_restored_sessions();

        let present = engine.sessions.iter().find(|s| s.id == "present").unwrap();
        assert_eq!(present.status, SessionStatus::Detached);
        let gone = engine.sessions.iter().find(|s| s.id == "gone").unwrap();
        assert_eq!(gone.status, SessionStatus::Exited);
    }

    #[test]
    fn shutdown_ptys_terminates_children() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // A provider that does not exit on its own: it must be SIGTERMed.
        let client = spawn_cat(worktree.path());
        engine.providers.insert(TabId::new("s1-slot"), client);

        engine.shutdown_ptys(Duration::from_secs(2));

        let client = engine.providers.get_mut(TabIdRef::new("s1-slot")).unwrap();
        assert!(
            client.is_exited() || client.try_wait().is_some(),
            "cat should have exited after SIGTERM"
        );
        let session = engine.sessions.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(session.status, SessionStatus::Detached);
    }

    #[test]
    fn shutdown_ptys_terminates_companion_terminal() {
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
        engine.sessions.push(session);

        // A `cat`-backed companion terminal that won't exit on its own; it must
        // be SIGTERMed by shutdown_ptys, just like an agent provider.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal_id, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        assert!(engine.companion_terminals.contains_key(&terminal_id));

        engine.shutdown_ptys(Duration::from_secs(2));

        let terminal = engine.companion_terminals.get_mut(&terminal_id).unwrap();
        assert!(
            terminal.client.is_exited() || terminal.client.try_wait().is_some(),
            "the companion terminal's cat should have exited after SIGTERM"
        );
    }

    /// A child that ignores the whole graceful-shutdown salvo (SIGTERM and
    /// SIGHUP, which `terminate()` sends back to back) so it must be `SIGKILLed`,
    /// and never exits on its own. The `trap` makes the shell ignore both; the
    /// `echo` then emits a marker AFTER the trap is installed, so a caller can
    /// poll `has_output()` to know the trap is live before signalling.
    /// Otherwise a signal that lands during shell startup (before `trap` runs)
    /// would kill it by default and the test would not exercise the force-kill
    /// path. The sleep loop keeps it alive without burning a core: the `sleep`
    /// runs in the same process group and inherits the ignore, so the salvo
    /// reaches neither half and the shell keeps looping until the SIGKILL.
    fn spawn_sigterm_ignorer(cwd: &Path) -> PtyClient {
        PtyClient::spawn_with_env(
            "sh",
            &[
                "-c".to_string(),
                "trap '' TERM HUP; echo ready; while true; do sleep 0.2; done".to_string(),
            ],
            cwd,
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn sigterm-ignorer")
    }

    /// Block until the SIGTERM-ignorer has printed its readiness marker (proof
    /// the `trap` is installed) or a timeout elapses.
    fn wait_until_ready(engine: &crate::engine::Engine, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !engine
            .providers
            .get(TabIdRef::new(id))
            .expect("provider present")
            .has_output()
        {
            assert!(
                Instant::now() < deadline,
                "sigterm-ignorer never signalled ready (trap not installed)"
            );
            sleep(Duration::from_millis(20));
        }
    }

    fn wait_until_terminal_ready(engine: &crate::engine::Engine, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !engine
            .companion_terminals
            .get(id)
            .expect("terminal present")
            .client
            .has_output()
        {
            assert!(
                Instant::now() < deadline,
                "terminal sigterm-ignorer never signalled ready"
            );
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shutdown_ptys_reports_clean_exit() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // `cat` exits promptly on SIGTERM, so the grace window is never hit.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));

        let report = engine.shutdown_ptys(Duration::from_secs(5));

        assert_eq!(report.agents_total, 1);
        assert_eq!(report.terminals_total, 0);
        assert_eq!(report.agents_exited, 1, "cat should exit on SIGTERM");
        assert!(
            !report.timed_out,
            "a SIGTERM-respecting child is not a timeout"
        );
        assert!(
            report.elapsed < Duration::from_secs(5),
            "a clean exit should return well before the deadline"
        );
    }

    /// A forced shutdown says its stragglers were killed, so they are dead
    /// and reaped by the time it returns, not merely sent a SIGKILL that the
    /// kernel has yet to act on. Read with no polling on purpose: the reap is
    /// recorded only by a wait.
    #[test]
    fn a_forced_shutdown_returns_only_once_the_kill_has_landed() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");
        let abort = std::sync::atomic::AtomicBool::new(true);

        let report = engine.shutdown_ptys_interruptible(Duration::from_secs(60), Some(&abort));

        assert!(report.timed_out, "the straggler was forced");
        let client = engine.providers.get(TabIdRef::new("s1-slot")).unwrap();
        assert!(
            client.reaped_at().is_some() && !client.is_live(),
            "the child the shutdown reports killed is reaped when it returns"
        );
    }

    #[test]
    fn shutdown_ptys_force_kills_stragglers_and_reports_timeout() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        // An agent that ignores SIGTERM: it must be force-killed at the deadline.
        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        // Ensure the trap is installed before signalling, so SIGTERM doesn't kill
        // the shell during startup and bypass the force-kill path under test.
        wait_until_ready(&engine, "s1-slot");

        let report = engine.shutdown_ptys(Duration::from_millis(300));

        assert!(report.timed_out, "a SIGTERM-ignoring child must time out");
        assert_eq!(report.agents_total, 1);
        assert_eq!(
            report.agents_exited, 0,
            "the straggler had not exited cleanly"
        );
        assert!(
            report.elapsed >= Duration::from_millis(300),
            "a timeout must wait out the full grace period"
        );

        // force_terminate sent SIGKILL to the group; the child must now die.
        let client = engine.providers.get_mut(TabIdRef::new("s1-slot")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(client.is_exited() || client.try_wait().is_some()) {
            assert!(
                Instant::now() < deadline,
                "force_terminate's SIGKILL should have reaped the straggler"
            );
            sleep(Duration::from_millis(20));
        }
    }

    /// The caller that waits is the one that can read keys and redraw (the
    /// flip's status screen lives on that thread), so the wait hands it a turn
    /// on every pass; the turn can end the wait by forcing the quit.
    #[test]
    fn the_shutdown_wait_gives_its_caller_a_turn_on_every_pass() {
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");

        let abort = std::sync::atomic::AtomicBool::new(false);
        let mut turns = 0;
        let report = engine.shutdown_ptys_waiting(Duration::from_secs(30), Some(&abort), || {
            turns += 1;
            if turns == 4 {
                abort.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        assert_eq!(turns, 4, "a turn per pass until the turn forced the quit");
        assert!(report.timed_out);
        assert!(
            report.elapsed < Duration::from_secs(5),
            "{:?}",
            report.elapsed
        );
    }

    #[test]
    fn shutdown_ptys_interruptible_aborts_the_wait_early() {
        // The second-signal escape hatch: an abort flip during the grace wait cuts
        // it short and force-kills, instead of waiting out the full (here 30s)
        // timeout behind a SIGTERM-ignoring child.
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");

        // Flip the abort ~200ms into the (30s) wait from another thread.
        let abort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let abort_setter = std::sync::Arc::clone(&abort);
        std::thread::spawn(move || {
            sleep(Duration::from_millis(200));
            abort_setter.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        let report = engine.shutdown_ptys_interruptible(Duration::from_secs(30), Some(&abort));

        assert!(report.timed_out, "an aborted wait force-kills survivors");
        assert!(
            report.elapsed < Duration::from_secs(5),
            "the abort must cut the 30s wait short, took {:?}",
            report.elapsed
        );

        // The straggler is still reaped by the force-kill.
        let client = engine.providers.get_mut(TabIdRef::new("s1-slot")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(client.is_exited() || client.try_wait().is_some()) {
            assert!(
                Instant::now() < deadline,
                "the aborted shutdown should still SIGKILL the straggler"
            );
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shutdown_ptys_no_children_is_a_silent_noop() {
        let (mut engine, _tmp) = test_engine();
        let report = engine.shutdown_ptys(Duration::from_secs(30));
        assert_eq!(report.agents_total, 0);
        assert_eq!(report.terminals_total, 0);
        assert!(!report.timed_out);
        assert_eq!(report.elapsed, Duration::ZERO);
    }

    #[test]
    fn shutdown_ptys_force_kills_straggler_terminal() {
        // The terminals tally/force-kill block is coded separately from the
        // agents one; exercise it directly so a copy-paste slip there is caught.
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
        engine.sessions.push(session);

        // A companion terminal backed by the SIGTERM-ignorer instead of `cat`.
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP; echo ready; while true; do :; done".to_string(),
        ];
        let (terminal_id, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        // Wait until the trap is installed (marker printed) before signalling.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !engine
            .companion_terminals
            .get(&terminal_id)
            .unwrap()
            .client
            .has_output()
        {
            assert!(Instant::now() < deadline, "terminal ignorer never readied");
            sleep(Duration::from_millis(20));
        }

        let report = engine.shutdown_ptys(Duration::from_millis(300));

        assert!(
            report.timed_out,
            "a SIGTERM-ignoring terminal must time out"
        );
        assert_eq!(report.terminals_total, 1);
        assert_eq!(report.agents_total, 0);
        assert_eq!(
            report.terminals_exited, 0,
            "the straggler terminal had not exited cleanly"
        );

        // force_terminate's SIGKILL must reap it.
        let term = engine.companion_terminals.get_mut(&terminal_id).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(term.client.is_exited() || term.client.try_wait().is_some()) {
            assert!(
                Instant::now() < deadline,
                "force_terminate should have reaped the straggler terminal"
            );
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shutdown_ptys_mixed_clean_and_straggler() {
        // One agent exits cleanly on SIGTERM, the other ignores it: the report
        // must count them separately and still flag timed_out, proving the
        // wait-loop's `.all(...)` aggregation does not short-circuit on the first
        // exited child.
        let (mut engine, _tmp) = test_engine();

        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.projects.push(sample_project(
            "p1",
            worktree.path().to_string_lossy().as_ref(),
        ));
        for id in ["clean", "straggler"] {
            let mut session = sample_session(id, "p1", "feat");
            session
                .workspace
                .as_managed_mut()
                .expect("managed test session")
                .worktree_path = worktree.path().to_string_lossy().to_string();
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
        }

        engine
            .providers
            .insert(TabId::new("clean"), spawn_cat(worktree.path()));
        engine.providers.insert(
            TabId::new("straggler"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "straggler");

        let report = engine.shutdown_ptys(Duration::from_millis(300));

        assert_eq!(report.agents_total, 2);
        assert_eq!(
            report.agents_exited, 1,
            "only the cat agent exits on SIGTERM"
        );
        assert!(report.timed_out, "the straggler forces a timeout");
        assert!(
            report.elapsed >= Duration::from_millis(300),
            "the loop must wait the full grace for the straggler, not stop early"
        );
    }

    #[test]
    fn shutdown_ptys_grace_zero_force_kills_without_waiting() {
        // grace == 0 means "force immediately": the wait loop is skipped, so a
        // straggler is SIGKILLed at once and reported timed_out, without one
        // pass of the wait. The passes are counted rather than timed, because
        // the SIGKILL's own settle wait is in the elapsed time and takes longer
        // than a poll on macOS.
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);

        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");

        let mut waits = 0;
        let report = engine.shutdown_ptys_waiting(Duration::ZERO, None, || waits += 1);

        assert!(
            report.timed_out,
            "grace 0 with a live child is a forced close"
        );
        assert_eq!(report.agents_exited, 0);
        assert_eq!(waits, 0, "grace 0 must not enter the 50ms poll loop");

        // The child must still be reaped by the immediate SIGKILL.
        let client = engine.providers.get_mut(TabIdRef::new("s1-slot")).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !(client.is_exited() || client.try_wait().is_some()) {
            assert!(
                Instant::now() < deadline,
                "grace-0 force_terminate should have reaped the child"
            );
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn shutdown_ptys_zero_grace_tallies_agent_and_terminal_as_forced() {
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
        engine.sessions.push(session);

        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP; echo ready; while true; do :; done".to_string(),
        ];
        let (terminal_id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        wait_until_terminal_ready(&engine, &terminal_id);

        let mut waits = 0;
        let report = engine.shutdown_ptys_waiting(Duration::ZERO, None, || waits += 1);

        assert_eq!(report.agents_total, 1);
        assert_eq!(report.terminals_total, 1);
        assert_eq!(report.agents_exited, 0);
        assert_eq!(report.terminals_exited, 0);
        assert!(report.timed_out);
        assert_eq!(waits, 0, "grace 0 waits no pass");
    }

    #[test]
    fn shutdown_ptys_pre_set_abort_skips_wait_and_force_kills() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        engine.providers.insert(
            TabId::new("straggler"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "straggler");
        let abort = std::sync::atomic::AtomicBool::new(true);

        let mut waits = 0;
        let report =
            engine.shutdown_ptys_waiting(Duration::from_secs(30), Some(&abort), || waits += 1);

        assert_eq!(report.agents_total, 1);
        assert_eq!(report.agents_exited, 0);
        assert!(report.timed_out);
        // Counted rather than timed: the SIGKILL's settle wait is in the
        // elapsed time and takes longer than a poll on macOS.
        assert_eq!(waits, 0, "an abort set beforehand waits no pass");
    }

    #[test]
    fn shutdown_ptys_tallies_clean_and_forced_agents_and_terminals() {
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
        engine.sessions.push(session);

        engine
            .providers
            .insert(TabId::new("clean-agent"), spawn_cat(worktree.path()));
        engine.providers.insert(
            TabId::new("forced-agent"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "forced-agent");

        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args.clear();
        engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create clean terminal");
        engine.config.terminal.command = "sh".to_string();
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "trap '' TERM HUP; echo ready; while true; do :; done".to_string(),
        ];
        let (forced_terminal_id, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create forced terminal");
        wait_until_terminal_ready(&engine, &forced_terminal_id);

        let report = engine.shutdown_ptys(Duration::from_millis(300));

        assert_eq!(report.agents_total, 2);
        assert_eq!(report.terminals_total, 2);
        assert_eq!(report.agents_exited, 1);
        assert_eq!(report.terminals_exited, 1);
        assert!(report.timed_out);
        assert!(report.elapsed >= Duration::from_millis(300));
    }

    #[test]
    fn shutdown_ptys_detaches_and_persists_session_owned_only_by_extra_tab() {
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
        session.status = SessionStatus::Active;
        session.desired_running = true;
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));

        let report = engine.shutdown_ptys(Duration::from_secs(2));

        assert_eq!(report.agents_exited, 1);
        let session = engine.sessions.iter().find(|item| item.id == "s1").unwrap();
        assert_eq!(session.status, SessionStatus::Detached);
        assert!(session.desired_running);
        let stored = engine
            .session_store
            .load_sessions()
            .unwrap()
            .into_iter()
            .find(|item| item.id == "s1")
            .expect("persisted session");
        assert_eq!(stored.status, SessionStatus::Detached);
        assert!(stored.desired_running);
    }

    #[test]
    fn begin_close_companion_terminal_moves_to_terminating_and_reaps_on_exit() {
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
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (tid, _label) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        assert!(engine.companion_terminals.contains_key(&tid));

        // Graceful close: out of the live map, into terminating, SIGTERM sent.
        let label = engine.begin_close_companion_terminal(&tid);
        assert!(label.is_some(), "returns the closed terminal's label");
        assert!(
            !engine.companion_terminals.contains_key(&tid),
            "the terminal leaves the live map immediately (UI updates now)"
        );
        assert_eq!(engine.terminating_ptys.len(), 1);
        assert_eq!(engine.terminating_ptys[0].kind, PrunedPtyKind::Terminal);
        assert!(
            engine.terminating_ptys[0].owner.is_some(),
            "the owning agent is recorded"
        );

        // `cat` exits on SIGTERM, so the reaper drops it well before any deadline.
        let deadline = Instant::now() + Duration::from_secs(3);
        while !engine.terminating_ptys.is_empty() {
            let dispatched = engine.reap_terminating_ptys();
            assert!(
                dispatched.removals.is_empty(),
                "a terminal has no deferred worktree"
            );
            assert!(Instant::now() < deadline, "terminal was never reaped");
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn poll_pty_activity_stamps_a_terminals_activity() {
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
        engine.sessions.push(session);
        // `cat` echoes stdin as a visible grid change, which sets `received_data`.
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        // The reader loop suppresses the post-resize redraw burst for 500ms, so
        // let that window lapse and drain any pre-window activity before relying
        // on the write below to be the stamping change.
        sleep(Duration::from_millis(600));
        engine.poll_pty_activity();
        engine.pty_activity.remove(&tid);

        engine
            .companion_terminals
            .get(&tid)
            .expect("terminal is live")
            .client
            .write_bytes(b"hello\n")
            .expect("write to terminal");

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            engine.poll_pty_activity();
            if engine.pty_activity.contains_key(&tid) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "poll_pty_activity never stamped the terminal's activity"
            );
            sleep(Duration::from_millis(20));
        }
    }

    /// Input to a program that has stopped reading fills its write queue, and
    /// what does not fit is dropped. That loss is said on the worker lane both
    /// surfaces drain, once while its warning is on screen, and never for input
    /// that arrived.
    #[test]
    fn dropped_input_is_said_once_per_episode() {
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
        engine.sessions.push(session);
        engine.config.terminal.command = "sh".to_string();
        // In line-by-line mode Linux discards input past its line buffer
        // instead of blocking the writer, so the queue would never fill: the
        // flood waits for the program to say its terminal is raw.
        engine.config.terminal.args = vec![
            "-c".to_string(),
            "stty raw -echo; printf ready; sleep 30".to_string(),
        ];
        let (tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine
            .companion_terminals
            .get(&tid)
            .expect("live")
            .client
            .has_output()
        {
            assert!(
                Instant::now() < deadline,
                "the program never said its terminal is raw"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let drop_statuses = |engine: &mut Engine| {
            let mut found = Vec::new();
            while let Ok(event) = engine.worker_rx.try_recv() {
                if let crate::worker::WorkerEvent::PollerStatus(status) = event
                    && status.key.as_deref() == Some(&format!("pty-input-dropped:{tid}"))
                {
                    found.push(status);
                }
            }
            found
        };

        let client = &engine.companion_terminals.get(&tid).expect("live").client;
        assert!(client.enqueue_bytes(b"hello"), "a short write fits");
        engine.poll_pty_activity();
        assert!(drop_statuses(&mut engine).is_empty(), "nothing was dropped");

        let client = &engine.companion_terminals.get(&tid).expect("live").client;
        let chunk = [b'x'; 64];
        let dropped = (0..4 * crate::pty::PTY_WRITE_QUEUE_CAP)
            .filter(|_| !client.enqueue_bytes(&chunk))
            .count();
        assert!(
            dropped > 0,
            "test premise: the queue filled and dropped input"
        );
        engine.poll_pty_activity();
        let said = drop_statuses(&mut engine);
        assert_eq!(said.len(), 1, "one warning for the episode");
        assert_eq!(said[0].tone, crate::statusline::StatusTone::Warning);
        assert!(
            said[0].message.contains("was dropped"),
            "{}",
            said[0].message
        );

        // The kernel may still be moving earlier input into the program's own
        // buffer, which frees a little room, so type until the queue is full.
        let client = &engine.companion_terminals.get(&tid).expect("live").client;
        assert!(
            (0..crate::pty::PTY_WRITE_QUEUE_CAP).any(|_| !client.enqueue_bytes(&chunk)),
            "the program is still not reading"
        );
        engine.poll_pty_activity();
        assert!(
            drop_statuses(&mut engine).is_empty(),
            "a drop inside the same episode is not said again"
        );
    }

    #[test]
    fn closing_a_terminal_clears_its_activity_and_input_entries() {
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
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("create companion terminal");

        // A recycled `term-N` id must not inherit stale activity/typing/pointer
        // state, so every entry must be gone once the terminal leaves the live
        // map. `pty_pointer` is asserted here and not only documented: its field
        // doc claims it is cleared wherever `pty_activity` is, and a claim
        // nothing pins is a claim that quietly stops being true.
        engine.pty_activity.insert(tid.clone(), Instant::now());
        engine
            .terminal_activity_at
            .insert(tid.clone(), chrono::Utc::now());
        engine.pty_input.insert(tid.clone(), Instant::now());
        engine.note_pty_pointer(&tid, crate::pty::PointerReport::Wheel);
        engine.pty_used.insert(tid.clone());
        assert!(engine.pty_pointer.contains_key(&tid), "armed for the test");

        engine.begin_close_companion_terminal(&tid);

        assert!(
            !engine.pty_activity.contains_key(&tid),
            "teardown must clear the terminal's activity entry"
        );
        assert!(
            !engine.terminal_activity_at.contains_key(&tid),
            "teardown must clear the terminal's activity time"
        );
        assert!(
            !engine.pty_input.contains_key(&tid),
            "teardown must clear the terminal's input entry"
        );
        assert!(
            !engine.pty_pointer.contains_key(&tid),
            "teardown must clear the terminal's pointer entry too"
        );
        assert!(
            !engine.pty_used.contains(&tid),
            "teardown must clear the terminal's use mark too"
        );
    }

    #[test]
    fn begin_close_session_terminals_leaves_project_terminals() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (session_tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_tid, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");

        engine.begin_close_session_terminals("s1");

        assert!(
            !engine.companion_terminals.contains_key(&session_tid),
            "the session's terminal is closed"
        );
        assert!(
            engine.companion_terminals.contains_key(&project_tid),
            "an over-broad close must not take the project terminal with it"
        );
    }

    #[test]
    fn begin_close_project_terminals_leaves_session_terminals() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (session_tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_tid, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");

        engine.begin_close_project_terminals("p1");

        assert!(
            !engine.companion_terminals.contains_key(&project_tid),
            "the project's terminal is closed"
        );
        assert!(
            engine.companion_terminals.contains_key(&session_tid),
            "the session terminal must be untouched"
        );
    }

    #[test]
    fn nothing_closes_a_standalone_terminal_but_the_user() {
        // The journey: a user keeps a standalone terminal open while they delete
        // an agent and remove a project. Both of those close their OWN terminals.
        // The standalone one is still there afterwards, because it belongs to
        // neither and nothing closes it automatically.
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        let (session_tid, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_tid, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_tid, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");

        engine.begin_close_session_terminals("s1");
        assert!(
            !engine.companion_terminals.contains_key(&session_tid),
            "deleting the agent closes the agent's own terminal"
        );
        assert!(
            engine.companion_terminals.contains_key(&standalone_tid),
            "deleting an agent must leave a terminal that belongs to no agent"
        );

        engine.begin_close_project_terminals("p1");
        assert!(
            !engine.companion_terminals.contains_key(&project_tid),
            "removing the project closes the project's own terminal"
        );
        assert!(
            engine.companion_terminals.contains_key(&standalone_tid),
            "removing a project must leave a terminal that belongs to no project"
        );
    }

    #[test]
    fn pruned_project_terminal_carries_project_owner_and_never_detaches_agent() {
        let (mut engine, _tmp) = test_engine();
        let repo = tempfile::tempdir().expect("project dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = repo.path().to_string_lossy().to_string();
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        engine.mark_session_status("s1", SessionStatus::Active);

        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let (terminal_id, _label) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("create project terminal");

        // Ctrl-d (EOF) makes cat exit.
        engine
            .companion_terminals
            .get(&terminal_id)
            .unwrap()
            .client
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if !pruned.is_empty() {
                break pruned;
            }
            assert!(Instant::now() < deadline, "project terminal never exited");
            sleep(Duration::from_millis(50));
        };

        let p = pruned
            .iter()
            .find(|p| p.id == terminal_id)
            .expect("project terminal pruned");
        assert_eq!(p.kind, PrunedPtyKind::Terminal);
        assert_eq!(
            p.owner,
            Some(crate::model::TerminalOwner::Project("p1".to_string())),
            "the prune must carry the project owner, not an empty-string orphan"
        );
        assert!(
            !p.agent_detached,
            "a project terminal exit never detaches an agent"
        );
        let status = engine
            .sessions
            .iter()
            .find(|s| s.id == "s1")
            .map(|s| s.status);
        assert_eq!(
            status,
            Some(SessionStatus::Active),
            "the agent's session status is untouched by a project terminal exit"
        );
    }

    #[test]
    fn reap_force_kills_a_straggler_past_its_deadline() {
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        let client = spawn_sigterm_ignorer(worktree.path());
        // Wait until the trap is installed (marker printed) before relying on the
        // force-kill: a SIGTERM during shell startup would kill it for the wrong
        // reason and the test wouldn't exercise force_terminate.
        let ready_by = Instant::now() + Duration::from_secs(3);
        while !client.has_output() {
            assert!(Instant::now() < ready_by, "ignorer never readied");
            sleep(Duration::from_millis(20));
        }
        // Push it as already past its deadline, so one reap must force-kill it.
        engine.terminating_ptys.push(TerminatingPty {
            client,
            deadline: Instant::now()
                .checked_sub(Duration::from_millis(1))
                .expect("the monotonic clock reads later than the rewind"),
            kind: PrunedPtyKind::Terminal,
            id: "t1".to_string(),
            label: "scratch".to_string(),
            owner: None,
            gone: crate::engine::PtyGoneNotice::default(),
        });

        let dispatched = engine.reap_terminating_ptys();
        assert_eq!(
            dispatched.removals,
            Vec::<crate::engine::lifecycle::DeferredWorktreeRemoval>::new()
        );
        assert!(
            engine.terminating_ptys.is_empty(),
            "a past-deadline straggler is force-killed and removed in one reap"
        );
    }

    #[test]
    fn reap_terminating_ptys_is_a_noop_when_empty() {
        let (mut engine, _tmp) = test_engine();
        let reaped = engine.reap_terminating_ptys();
        assert_eq!(
            reaped.removals,
            Vec::<crate::engine::lifecycle::DeferredWorktreeRemoval>::new()
        );
        assert_eq!(
            reaped.detach_finals,
            Vec::<crate::engine::status_op::ResolvedFinal>::new()
        );
    }

    #[test]
    fn begin_delete_session_gracefully_closes_agent_and_defers_worktree() {
        use crate::engine::BeginDeleteSessionOutcome;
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
        engine.sessions.push(session);
        // A live agent PTY that exits on SIGTERM.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(
            matches!(outcome, BeginDeleteSessionOutcome::AsyncStarted { .. }),
            "a worktree-removing delete returns the deferred (AsyncStarted) outcome"
        );
        // The agent PTY is gracefully closed: out of `providers`, into the
        // terminating set, with the worktree removal captured for after it exits.
        assert!(!engine.providers.contains_key(TabIdRef::new("s1-slot")));
        assert_eq!(engine.terminating_ptys.len(), 1);
        assert_eq!(engine.terminating_ptys[0].kind, PrunedPtyKind::Agent);
        assert_eq!(engine.pending_group_removals.len(), 1);
        let group = &engine.pending_group_removals[0];
        assert!(group.pending_ids.contains("s1-slot"));
        let req = &group.removal;
        assert_eq!(req.session_id, "s1");
        assert_eq!(req.managed.worktree_path, worktree.path().to_string_lossy());

        // Once the agent exits (SIGTERM), the reaper hands the removal back to be
        // dispatched, never before.
        let deadline = Instant::now() + Duration::from_secs(3);
        let removals = loop {
            let r = engine.reap_terminating_ptys().removals;
            if !r.is_empty() {
                break r;
            }
            assert!(Instant::now() < deadline, "agent never reaped");
            sleep(Duration::from_millis(20));
        };
        assert_eq!(removals.len(), 1);
        assert_eq!(removals[0].session_id, "s1");
    }

    #[test]
    fn begin_delete_session_removes_worktree_immediately_when_no_live_agent() {
        use crate::engine::BeginDeleteSessionOutcome;
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");
        // The project's repository is somewhere else: a worktree that IS a
        // project's repository is never removed.
        let repo = tempfile::tempdir().expect("repo dir");
        engine
            .projects
            .push(sample_project("p1", repo.path().to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = worktree.path().to_string_lossy().to_string();
        engine.sessions.push(session);
        // No provider inserted: the agent already exited.

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        // Nothing to reap (no PTY), and the removal was dispatched right away
        // rather than lost: the in-flight guard proves the worker was spawned.
        assert!(engine.terminating_ptys.is_empty());
        assert!(
            engine.pending_deletions.contains("s1"),
            "the worktree removal is dispatched immediately when there is no PTY"
        );
    }

    #[test]
    fn prune_extra_tab_exit_is_quiet_and_keeps_session_active() {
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
        engine.sessions.push(session);
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        // The session-slot tab is live (keyed by its own tab id) AND an extra tab
        // of s1 (agent_tabs row + a tab-keyed provider). Only the extra tab exits,
        // so the agent must stay Active: no tab is privileged, but a live sibling
        // keeps the session up.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));

        // Make the extra tab's PTY exit (Ctrl-d EOF).
        engine
            .providers
            .get(TabIdRef::new("tab-2"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let pruned = loop {
            let pruned = engine.prune_exited_ptys();
            if !pruned.is_empty() || !engine.providers.contains_key(TabIdRef::new("tab-2")) {
                break pruned;
            }
            assert!(Instant::now() < deadline, "extra tab never reported exit");
            sleep(Duration::from_millis(50));
        };

        let p = pruned
            .iter()
            .find(|p| p.id == "tab-2")
            .expect("extra tab pruned");
        assert_eq!(p.kind, PrunedPtyKind::Agent);
        assert_eq!(
            p.owner,
            Some(crate::model::TerminalOwner::Session("s1".to_string())),
            "resolves the owning session"
        );
        // The label names the AGENT, which is its title when it has one, not
        // the branch underneath. A standalone agent has no branch to fall back
        // to, so every label site now goes through the one display rule.
        assert!(
            p.label.contains("s1-title") && p.label.contains("codex"),
            "label names the agent + provider, not a raw UUID: {}",
            p.label
        );
        // The session-slot tab is still live, so the agent stays Active.
        let status = engine
            .sessions
            .iter()
            .find(|s| s.id == "s1")
            .map(|s| s.status);
        assert_eq!(
            status,
            Some(crate::model::SessionStatus::Active),
            "an extra-tab exit must not detach an agent whose session-slot tab is still live"
        );
    }

    #[test]
    fn prune_last_live_tab_exit_detaches_even_when_it_is_an_extra_tab() {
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
        engine.sessions.push(session);
        engine.mark_session_status("s1", crate::model::SessionStatus::Active);
        // Only an extra tab is live (the session-slot tab is dormant). When it
        // exits it is the agent's LAST live tab, so the agent detaches.
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));
        engine
            .providers
            .get(TabIdRef::new("tab-2"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let pruned = engine.prune_exited_ptys();
            if !pruned.is_empty() || !engine.providers.contains_key(TabIdRef::new("tab-2")) {
                break;
            }
            assert!(Instant::now() < deadline, "extra tab never reported exit");
            sleep(Duration::from_millis(50));
        }

        let status = engine
            .sessions
            .iter()
            .find(|s| s.id == "s1")
            .map(|s| s.status);
        assert_eq!(
            status,
            Some(crate::model::SessionStatus::Detached),
            "the last live tab exiting detaches the agent, even an extra one"
        );
    }

    #[test]
    fn prune_exited_extra_tab_clears_the_running_provider_pin() {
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
        engine.sessions.push(session);
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));
        // A retarget-while-live pinned the OLD provider so the UI kept showing it.
        // When the tab exits on its own, that pin must be cleared (else the dormant
        // tab shows the wrong provider forever + the map leaks).
        engine.running_provider_pins.insert(
            TabId::new("tab-2"),
            crate::model::ProviderKind::new("claude"),
        );

        engine
            .providers
            .get(TabIdRef::new("tab-2"))
            .unwrap()
            .write_bytes(b"\x04")
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            engine.prune_exited_ptys();
            if !engine.providers.contains_key(TabIdRef::new("tab-2")) {
                break;
            }
            assert!(Instant::now() < deadline, "extra tab never reported exit");
            sleep(Duration::from_millis(50));
        }
        assert!(
            !engine
                .running_provider_pins
                .contains_key(TabIdRef::new("tab-2")),
            "the exited tab's stale provider pin must be cleared"
        );
    }

    #[test]
    fn begin_delete_session_parks_a_group_barrier_over_every_live_tab() {
        use crate::engine::BeginDeleteSessionOutcome;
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
        engine.sessions.push(session);
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        // Both the session-slot tab and the extra tab have a live PTY.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        // Every live tab PTY (Main + Support) is now terminating, and the worktree
        // removal is parked on ONE group barrier over both, not on any single
        // entry (which would fire when the first, not the last, tab reaps).
        assert_eq!(engine.terminating_ptys.len(), 2);
        assert_eq!(engine.pending_group_removals.len(), 1);
        let group = &engine.pending_group_removals[0];
        assert!(group.pending_ids.contains("s1-slot") && group.pending_ids.contains("tab-2"));
        assert_eq!(group.removal.session_id, "s1");
    }

    #[test]
    fn begin_delete_session_waits_for_a_straggler_already_in_terminating_ptys() {
        // `begin_delete_session`'s `live_tabs` barrier must fold in a tab that
        // is already out of `providers` but still parked in `terminating_ptys`
        // under its own SIGTERM grace period: that process is still alive and
        // still using the worktree as its cwd, so the barrier must not clear
        // until it does too.
        use crate::engine::BeginDeleteSessionOutcome;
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
        engine.sessions.push(session);
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));

        // The session-slot tab is still live; "tab-2" was closed moments earlier and is
        // already a straggler in `terminating_ptys` (not in `providers` at all).
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        let far = Instant::now() + Duration::from_secs(60);
        engine.terminating_ptys.push(TerminatingPty {
            client: spawn_cat(worktree.path()),
            deadline: far,
            kind: PrunedPtyKind::Agent,
            id: "tab-2".to_string(),
            label: "feat".to_string(),
            owner: Some(super::TerminatingOwner {
                session_id: "s1".to_string(),
                provider: Some(crate::model::ProviderKind::new("codex")),
            }),
            gone: crate::engine::PtyGoneNotice::default(),
        });

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        // The slot tab gets its own new terminating entry; "tab-2" keeps its existing one
        // (begin_delete_session must NOT re-issue a close for an already-closing
        // straggler). Both must be listed on ONE group barrier.
        assert_eq!(engine.terminating_ptys.len(), 2);
        assert_eq!(engine.pending_group_removals.len(), 1);
        let group = &engine.pending_group_removals[0];
        assert!(
            group.pending_ids.contains("s1-slot") && group.pending_ids.contains("tab-2"),
            "the group barrier must wait for the already-terminating straggler too: {:?}",
            group.pending_ids
        );
    }

    /// A tab closed a moment before the delete has already lost its row, so the
    /// tab table can no longer say whose its terminating PTY is. The entry
    /// recorded its owner when it started terminating, and the delete waits for
    /// it through that.
    #[test]
    fn a_delete_waits_for_a_tab_closed_just_before_it() {
        use crate::engine::BeginDeleteSessionOutcome;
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
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        let tab = sample_tab("tab-2", "s1", "codex", 1);
        engine.session_store.insert_agent_tab(&tab).unwrap();
        engine.agent_tabs.insert(TabId::new("tab-2"), tab);
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_sigterm_ignorer(worktree.path()));
        wait_until_ready(&engine, "tab-2");

        engine
            .close_tab("s1", "tab-2")
            .expect("close the extra tab");
        assert!(
            engine.owning_session_for_tab("tab-2").is_none(),
            "the closed tab's row is gone, so only its own record knows its agent"
        );
        let entry = engine
            .terminating_ptys
            .iter()
            .find(|entry| entry.id == "tab-2")
            .expect("the closed tab is terminating");
        assert_eq!(
            entry.owner,
            Some(super::TerminatingOwner {
                session_id: "s1".to_string(),
                provider: Some(crate::model::ProviderKind::new("codex")),
            })
        );

        let outcome =
            engine.begin_delete_session("s1", crate::engine::WorktreeOnDelete::Remove, None);
        assert!(matches!(
            outcome,
            BeginDeleteSessionOutcome::AsyncStarted { .. }
        ));
        assert_eq!(engine.pending_group_removals.len(), 1);
        assert!(
            engine.pending_group_removals[0]
                .pending_ids
                .contains("tab-2"),
            "the removal waits for the closed tab's process"
        );
        assert!(
            !engine.pending_deletions.contains("s1"),
            "and nothing was dispatched while it runs"
        );
    }

    #[test]
    fn group_barrier_dispatches_worktree_removal_only_after_the_last_tab_reaps() {
        use super::{DeferredWorktreeRemoval, GroupWorktreeRemoval};
        let (mut engine, _tmp) = test_engine();
        let worktree = tempfile::tempdir().expect("worktree dir");

        // Two terminating tab PTYs under one group barrier. The "main" cat is
        // SIGTERMed (it will reap); the "support" cat is left running with a far
        // deadline so it stays until we expire it by hand, a deterministic stand-in
        // for a sibling tab that outlives the first.
        let main = spawn_cat(worktree.path());
        main.terminate();
        let support = spawn_cat(worktree.path());
        let far = Instant::now() + Duration::from_secs(60);
        for (id, client) in [("s1", main), ("tab-2", support)] {
            engine.terminating_ptys.push(TerminatingPty {
                client,
                deadline: far,
                kind: PrunedPtyKind::Agent,
                id: id.to_string(),
                label: "feat".to_string(),
                owner: None,
                gone: crate::engine::PtyGoneNotice::default(),
            });
        }
        engine.pending_group_removals.push(GroupWorktreeRemoval {
            pending_ids: ["s1".to_string(), "tab-2".to_string()]
                .into_iter()
                .collect(),
            removal: DeferredWorktreeRemoval {
                branches: crate::branch_history::BranchPlan::default(),
                session_id: "s1".to_string(),
                project_path: "/tmp/p".to_string(),
                managed: crate::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "feat".to_string(),
                    initial_branch: "feat".to_string(),
                    branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                    worktree_path: worktree.path().to_string_lossy().to_string(),
                },
                busy_message: "removing".to_string().into(),
                processes: crate::engine::RemovalProcesses::none(),
            },
        });

        // Reap until the SIGTERMed "main" cat is gone. The "support" cat is still
        // alive (blocked on stdin, far deadline), so the group must NOT dispatch.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let dispatched = engine.reap_terminating_ptys();
            assert!(
                dispatched.removals.is_empty(),
                "removal must not fire while a sibling tab is still terminating"
            );
            if engine.terminating_ptys.len() == 1 {
                break;
            }
            assert!(Instant::now() < deadline, "session-slot tab never reaped");
            sleep(Duration::from_millis(20));
        }
        assert_eq!(engine.pending_group_removals.len(), 1);
        assert!(
            engine.pending_group_removals[0]
                .pending_ids
                .contains("tab-2")
        );

        // Expire the survivor's deadline: the next reap force-kills it, empties the
        // group, and dispatches the worktree removal EXACTLY ONCE.
        engine.terminating_ptys[0].deadline = Instant::now()
            .checked_sub(Duration::from_millis(1))
            .expect("the monotonic clock reads later than the rewind");
        let dispatched = engine.reap_terminating_ptys().removals;
        assert_eq!(
            dispatched.len(),
            1,
            "removal dispatched once, only after the last tab reaped"
        );
        assert_eq!(dispatched[0].session_id, "s1");
        assert!(engine.pending_group_removals.is_empty());
    }

    #[test]
    fn format_shutdown_start_pluralizes() {
        assert_eq!(
            format_shutdown_start(1, 1, Duration::from_secs(30)),
            "Requesting 1 agent and 1 terminal to gracefully shut down, timeout 30s."
        );
        assert_eq!(
            format_shutdown_start(2, 0, Duration::from_secs(5)),
            "Requesting 2 agents and 0 terminals to gracefully shut down, timeout 5s."
        );
    }

    #[test]
    fn format_shutdown_result_clean_and_forced() {
        let clean = super::ShutdownReport {
            agents_total: 2,
            terminals_total: 1,
            agents_exited: 2,
            terminals_exited: 1,
            elapsed: Duration::from_millis(340),
            timed_out: false,
        };
        assert_eq!(
            format_shutdown_result(&clean),
            "All 2 agents and 1 terminal exited gracefully in 0.3s."
        );

        let forced = super::ShutdownReport {
            agents_total: 3,
            terminals_total: 2,
            agents_exited: 1,
            terminals_exited: 2,
            elapsed: Duration::from_secs(30),
            timed_out: true,
        };
        assert_eq!(
            format_shutdown_result(&forced),
            "1 agent and 2 terminals exited successfully. \
             Force-closing 2 agents and 0 terminals, then exiting..."
        );
    }

    // ── Detaching an agent from outside its own app ──────────────────

    /// Poll the reaper until a detach outcome lands, or fail loudly.
    ///
    /// A wall-clock wait rather than a fixed sleep, because the grace is a real
    /// deadline the reaper compares against `Instant::now()`: the outcome cannot
    /// arrive before it, and the machine decides how long after.
    fn reap_until_detach_final(
        engine: &mut Engine,
        within: Duration,
    ) -> Vec<crate::engine::ResolvedFinal> {
        let deadline = Instant::now() + within;
        loop {
            let reaped = engine.reap_terminating_ptys();
            if !reaped.detach_finals.is_empty() {
                return reaped.detach_finals;
            }
            assert!(
                Instant::now() < deadline,
                "no detach outcome within {within:?}"
            );
            sleep(Duration::from_millis(20));
        }
    }

    fn detach_test_engine() -> (Engine, crate::test_scratch::ScratchDir, TempDir) {
        let (mut engine, tmp) = test_engine();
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
        engine.sessions.push(session);
        engine.mark_session_status("s1", SessionStatus::Active);
        engine.mark_session_desired_running("s1", crate::model::DesiredRunning::Running);
        (engine, tmp, worktree)
    }

    #[test]
    fn begin_detach_session_reports_an_unknown_session() {
        let (mut engine, _tmp, _wt) = detach_test_engine();
        assert!(matches!(
            engine.begin_detach_session("nope"),
            super::DetachSessionOutcome::UnknownSession
        ));
    }

    #[test]
    fn begin_detach_session_refuses_an_agent_with_no_live_process() {
        let (mut engine, _tmp, _wt) = detach_test_engine();
        let super::DetachSessionOutcome::NotRunning { label } = engine.begin_detach_session("s1")
        else {
            panic!("a dormant agent has nothing to detach");
        };
        assert_eq!(
            super::detach_not_running_message(&label),
            "Agent \"s1-title\" is not running, so there is nothing to detach."
        );
        // The refusal changed nothing.
        assert!(engine.pending_detachments.is_empty());
        assert!(engine.terminating_ptys.is_empty());
    }

    /// The polite path: every live tab leaves `providers` for the terminating
    /// set (`SIGTERMed`, not `SIGKILLed` by a drop), and the agent is already
    /// Detached in the list rather than waiting for the reaper to say so.
    #[test]
    fn begin_detach_session_terminates_every_live_tab_and_detaches_at_once() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_cat(worktree.path()));

        let super::DetachSessionOutcome::Started {
            label,
            key,
            grace_seconds,
            busy,
        } = engine.begin_detach_session("s1")
        else {
            panic!("a live agent detaches");
        };
        assert_eq!(label, "s1-title");
        assert_eq!(key, "detach-agent:s1");
        assert_eq!(grace_seconds, 30, "the configured shutdown grace");
        assert_eq!(busy, "Asking \"s1-title\" to shut down…");
        assert!(
            engine.live_status_keys.is_live(&key),
            "the busy is registered as live work, so it is never timed out"
        );

        assert!(!engine.providers.contains_key(TabIdRef::new("s1-slot")));
        assert!(!engine.providers.contains_key(TabIdRef::new("tab-2")));
        assert_eq!(engine.terminating_ptys.len(), 2);
        assert_eq!(
            engine.sessions[0].status,
            SessionStatus::Detached,
            "the row says Detached immediately, not once the child is reaped"
        );
        assert!(
            !engine.sessions[0].desired_running,
            "a deliberate detach must not be undone by the auto-reopen sweep"
        );
        // ONE outcome for the whole agent, however many tabs it had.
        assert_eq!(engine.pending_detachments.len(), 1);
        assert_eq!(engine.pending_detachments[0].pending_ids.len(), 2);
    }

    /// The clean ending: the child exits on SIGTERM inside the grace, and the
    /// keyed final that retires the busy says so.
    #[test]
    fn detaching_reports_a_clean_shutdown_when_the_child_exits() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        let super::DetachSessionOutcome::Started { key, .. } = engine.begin_detach_session("s1")
        else {
            panic!("a live agent detaches");
        };

        let deadline = Instant::now() + Duration::from_secs(5);
        let finals = loop {
            let reaped = engine.reap_terminating_ptys();
            if !reaped.detach_finals.is_empty() {
                break reaped.detach_finals;
            }
            assert!(Instant::now() < deadline, "the detached agent never reaped");
            sleep(Duration::from_millis(20));
        };
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].key, key);
        assert_eq!(
            final_words(&finals[0].outcome),
            (
                crate::statusline::StatusTone::Info,
                "Agent \"s1-title\" shut down and is now detached. Resume it from its \
                 row when you need it again."
            )
        );
        assert!(engine.pending_detachments.is_empty());
    }

    /// The forced ending, with a child that really does survive the salvo: the
    /// grace runs out, the reaper SIGKILLs, and the final says so and quotes the
    /// wait it promised.
    ///
    /// `wait_until_ready` before the detach is what makes this honest. Without
    /// it the signals land during shell startup, before `trap` runs, the shell
    /// dies by default and the reaper takes the CLEAN branch, which is a racy
    /// fixture rather than a fact about `terminate()`.
    #[test]
    fn detaching_reports_a_force_close_when_the_child_ignores_the_signals() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine.config.shutdown_timeout_seconds = 2;
        engine.providers.insert(
            TabId::new("s1-slot"),
            spawn_sigterm_ignorer(worktree.path()),
        );
        wait_until_ready(&engine, "s1-slot");

        let super::DetachSessionOutcome::Started { grace_seconds, .. } =
            engine.begin_detach_session("s1")
        else {
            panic!("a live agent detaches");
        };
        assert_eq!(grace_seconds, 2);

        // Nothing is due before the deadline: the child is alive and ignoring.
        assert!(
            engine.reap_terminating_ptys().detach_finals.is_empty(),
            "the outcome must wait out the grace, not pre-empt it"
        );

        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(10));
        assert_eq!(finals.len(), 1);
        assert_eq!(
            final_words(&finals[0].outcome),
            (
                crate::statusline::StatusTone::Warning,
                "Agent \"s1-title\" did not exit within 2 seconds and was \
                 force-closed; it is now detached."
            ),
            "the forced sentence quotes the wait the confirmation promised, not \
             whatever config says now"
        );
    }

    /// One oracle, and it is the LIVE-PTY one. A tab whose launch is in flight
    /// makes `any_tab_active` true, but there is no process to ask to shut down,
    /// so the detach must refuse it rather than report success over something
    /// that never came up. The surfaces gate on this answer, so they refuse the
    /// same agents the engine refuses.
    #[test]
    fn a_launch_still_in_flight_is_not_something_to_detach() {
        let (mut engine, _tmp, _wt) = detach_test_engine();
        engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new(
            "s1-slot",
        )));

        assert!(
            engine.any_tab_active("s1"),
            "an in-flight launch does count as active",
        );
        assert!(
            !engine.is_detachable("s1"),
            "but there is no process to ask anything of"
        );
        assert_eq!(engine.live_tab_count("s1"), 0);
        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::NotRunning { .. }
        ));
    }

    /// The projected answer is the engine's own, so the browser's menu gate and
    /// the engine cannot disagree.
    #[test]
    fn the_view_model_projects_the_engines_own_detachable_answer() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        let view = engine.session_view("s1").expect("a view");
        assert!(!view.detachable, "nothing running, nothing to detach");

        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        let view = engine.session_view("s1").expect("a view");
        assert!(view.detachable);
        assert_eq!(view.detachable, engine.is_detachable("s1"));
    }

    /// The exact confirmation sentence, for one tab and for three. Pinned
    /// verbatim, and mirrored by a TypeScript test asserting the same two
    /// strings, so a change to either surface's copy fails on the side that
    /// changed instead of quietly leaving the two dialogs disagreeing.
    #[test]
    fn the_confirm_body_reads_the_same_on_both_surfaces() {
        assert_eq!(
            super::detach_confirm_body("feat/login", 30, 1),
            "dux will ask \"feat/login\" to shut down and wait up to 30 seconds for it \
             to exit before forcing it. The agent stays in the list as Detached, and \
             you can resume it later. Anything the agent is doing right now is \
             interrupted.",
            "one running tab needs no sentence about the others"
        );
        assert_eq!(
            super::detach_confirm_body("feat/login", 45, 3),
            "dux will ask \"feat/login\" to shut down and wait up to 45 seconds for it \
             to exit before forcing it. The agent stays in the list as Detached, and \
             you can resume it later. Anything the agent is doing right now is \
             interrupted. All 3 running tabs stop together.",
            "the menu names one agent, so a scope of three conversations is said out loud"
        );
        // Nothing running is not a case the dialog can be opened in, but the
        // builder must not invent a tail for it either.
        assert!(
            !super::detach_confirm_body("feat/login", 30, 0).contains("stop together"),
            "no tail below two running tabs"
        );
    }

    /// The agent was relaunched while dux was still waiting for the old child.
    /// Announcing "it is now detached" over a running agent would be a sentence
    /// the screen contradicts, so the spinner is retired with nothing said.
    #[test]
    fn a_detach_says_nothing_when_the_agent_was_relaunched_while_it_waited() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::Started { .. }
        ));

        // Somebody did not want to wait and started the agent again on the very
        // same tab, which is the reviewer's probe.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine.mark_session_status("s1", SessionStatus::Active);

        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(5));
        assert_eq!(finals.len(), 1, "the spinner still has to come down");
        assert_eq!(
            finals[0].outcome,
            crate::engine::Final::Clear,
            "a running agent must not be told it is detached"
        );
        assert_eq!(finals[0].key, "detach-agent:s1");
    }

    /// The outcome is for whoever asked. A browser tab's detach raises a spinner
    /// scoped to that connection, so its answer has to be scoped the same way or
    /// the spinner and the sentence explaining it land on different screens.
    #[test]
    fn a_detach_outcome_is_addressed_to_whoever_asked_for_it() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine.current_origin = crate::statusline::StatusScope::Connection("conn-7".to_string());
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::Started { .. }
        ));
        // Reset the way the engine actor does once the command is processed, so
        // the scope can only have survived by travelling on the request.
        engine.current_origin = crate::statusline::StatusScope::All;

        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(5));
        assert_eq!(
            finals[0].scope,
            crate::statusline::StatusScope::Connection("conn-7".to_string())
        );
    }

    /// A detach the terminal UI started has no originating connection, so its
    /// outcome stays a broadcast, exactly as its busy was.
    #[test]
    fn a_detach_with_no_originating_connection_stays_a_broadcast() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::Started { .. }
        ));
        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(5));
        assert_eq!(finals[0].scope, crate::statusline::StatusScope::All);
    }

    /// Same rule for an agent that was deleted mid-wait: there is no row left to
    /// say anything about, so nothing is said.
    #[test]
    fn a_detach_says_nothing_when_the_agent_was_deleted_while_it_waited() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::Started { .. }
        ));
        engine.sessions.clear();

        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(5));
        assert_eq!(finals.len(), 1);
        assert_eq!(finals[0].outcome, crate::engine::Final::Clear);
    }

    /// One agent, two tabs, one message: the final waits for the LAST tab, and a
    /// single force-close anywhere in the agent makes the whole outcome forced.
    #[test]
    fn a_multi_tab_detach_emits_one_final_once_every_tab_is_reaped() {
        let (mut engine, _tmp, worktree) = detach_test_engine();
        engine.config.shutdown_timeout_seconds = 2;
        // One tab exits on the signal, the other ignores it and has to be
        // killed. Both endings inside one detach, which is exactly the case the
        // barrier has to answer with ONE sentence.
        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(worktree.path()));
        engine
            .agent_tabs
            .insert(TabId::new("tab-2"), sample_tab("tab-2", "s1", "codex", 1));
        engine
            .providers
            .insert(TabId::new("tab-2"), spawn_sigterm_ignorer(worktree.path()));
        wait_until_ready(&engine, "tab-2");

        assert!(matches!(
            engine.begin_detach_session("s1"),
            super::DetachSessionOutcome::Started { .. }
        ));
        let finals = reap_until_detach_final(&mut engine, Duration::from_secs(10));
        assert_eq!(
            finals.len(),
            1,
            "one detach is one message, never one per tab"
        );
        let crate::engine::Final::Message { text, tone, .. } = &finals[0].outcome else {
            panic!("a detach always says what happened");
        };
        assert_eq!(tone, &crate::statusline::StatusTone::Warning);
        assert!(
            text.contains("force-closed"),
            "one forced tab makes the agent's outcome forced: {text}"
        );
    }

    /// Every pty with a process behind it, and nothing else: each live provider
    /// tab (the slot tab and an extra one alike) and each terminal whatever owns
    /// it. A dormant tab is a row with no process, so it is not a pty at all.
    /// Sorted, so a caller that announces one fact per pty announces them in the
    /// same order every time.
    #[test]
    fn running_pty_ids_names_every_live_tab_and_terminal_and_no_dormant_tab() {
        let (mut engine, _tmp) = test_engine();
        let dir = tempfile::tempdir().expect("working dir");
        let path = dir.path().to_string_lossy().to_string();
        engine.projects.push(sample_project("p1", &path));
        let mut session = sample_session("s1", "p1", "feat");
        session
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .worktree_path = path.clone();
        engine.sessions.push(session);
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];

        engine
            .providers
            .insert(TabId::new("s1-slot"), spawn_cat(dir.path()));
        engine
            .providers
            .insert(TabId::new("s1-tab-2"), spawn_cat(dir.path()));
        // An extra tab with a row and no process: dormant.
        engine.agent_tabs.insert(
            TabId::new("s1-tab-3"),
            sample_tab("s1-tab-3", "s1", "claude", 2),
        );
        let (session_terminal, _) = engine
            .create_companion_terminal("s1", 24, 80)
            .expect("session terminal");
        let (project_terminal, _) = engine
            .create_project_terminal("p1", 24, 80)
            .expect("project terminal");
        let (standalone_terminal, _) = engine
            .create_standalone_terminal(24, 80)
            .expect("standalone terminal");

        let mut expected = vec![
            "s1-slot".to_string(),
            "s1-tab-2".to_string(),
            session_terminal,
            project_terminal,
            standalone_terminal,
        ];
        expected.sort();
        assert_eq!(engine.running_pty_ids(), expected);

        engine.providers.remove(TabIdRef::new("s1-tab-2"));
        assert!(
            !engine.running_pty_ids().contains(&"s1-tab-2".to_string()),
            "a tab whose process is gone is no longer a pty"
        );
    }
}
