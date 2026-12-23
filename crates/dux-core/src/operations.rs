//! The operation registry: what a client that asked for a change can learn about
//! how it really ended. A route may answer before the work finishes, so the record
//! it opens is closed by the keyed final or launch report the work produces. It is
//! memory only and lost on restart, like the connections that could ask about it.
//! An open record also holds the admission keys of what its change is changing, so
//! a second change is refused until it finishes, which is what releases them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::prose::ProseSegment;
use crate::statusline::StatusTone;

/// What kind of change a record follows. Spelled `noun.verb` on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum OperationKind {
    /// Adding a project.
    #[serde(rename = "project.add")]
    ProjectAdd,
    /// Removing a project.
    #[serde(rename = "project.remove")]
    ProjectRemove,
    /// Switching a project's folder to another branch and making it the base.
    #[serde(rename = "project.set_base")]
    ProjectSetBase,
    /// Pulling a project's folder from its remote.
    #[serde(rename = "project.pull")]
    ProjectPull,
    /// Checking a project's folder out on its default branch.
    #[serde(rename = "project.checkout_default")]
    ProjectCheckoutDefault,
    /// Creating an agent.
    #[serde(rename = "agent.create")]
    AgentCreate,
    /// Renaming an agent, and its branch when asked.
    #[serde(rename = "agent.rename")]
    AgentRename,
    /// Deleting an agent.
    #[serde(rename = "agent.delete")]
    AgentDelete,
    /// Stopping an agent.
    #[serde(rename = "agent.stop")]
    AgentStop,
    /// Starting an agent.
    #[serde(rename = "agent.start")]
    AgentStart,
    /// Checking an agent's branch out again where its missing working copy was.
    #[serde(rename = "agent.recreate")]
    AgentRecreate,
    /// Running a project's startup command again in an agent's worktree.
    #[serde(rename = "agent.startup_rerun")]
    StartupRerun,
    /// Pushing an agent's branch to its remote.
    #[serde(rename = "agent.push")]
    AgentPush,
    /// Pulling an agent's branch from its remote.
    #[serde(rename = "agent.pull")]
    AgentPull,
    /// Opening a tab.
    #[serde(rename = "tab.create")]
    TabCreate,
    /// Closing a tab.
    #[serde(rename = "tab.close")]
    TabClose,
    /// Starting a tab.
    #[serde(rename = "tab.start")]
    TabStart,
    /// Stopping a tab.
    #[serde(rename = "tab.stop")]
    TabStop,
    /// Starting a new conversation in a tab.
    #[serde(rename = "tab.new_conversation")]
    TabNewConversation,
    /// Making a tab the agent's first tab.
    #[serde(rename = "tab.make_first")]
    TabMakeFirst,
    /// Opening a terminal.
    #[serde(rename = "terminal.create")]
    TerminalCreate,
    /// Closing a terminal.
    #[serde(rename = "terminal.close")]
    TerminalClose,
    /// Saving a macro.
    #[serde(rename = "macro.set")]
    MacroSet,
    /// Removing a macro.
    #[serde(rename = "macro.remove")]
    MacroRemove,
    /// Saving a global environment variable.
    #[serde(rename = "env.set")]
    EnvSet,
    /// Removing a global environment variable.
    #[serde(rename = "env.remove")]
    EnvRemove,
    /// Reloading the config.
    #[serde(rename = "config.reload")]
    ConfigReload,
    /// Attaching a pull request to an agent.
    #[serde(rename = "pr.attach")]
    PrAttach,
    /// Detaching a pull request from an agent.
    #[serde(rename = "pr.detach")]
    PrDetach,
    /// Hiding one of an agent's pull requests.
    #[serde(rename = "pr.hide")]
    PrHide,
    /// Showing a hidden pull request again.
    #[serde(rename = "pr.show")]
    PrShow,
    /// Choosing how an agent's pull requests are ordered.
    #[serde(rename = "pr.sort")]
    PrSort,
    /// Moving one of an agent's pull requests, or putting them all in a new
    /// order.
    #[serde(rename = "pr.move")]
    PrMove,
    /// Placing a row in the sidebar, and switching its sort when a move does.
    #[serde(rename = "sidebar.move")]
    SidebarMove,
    /// Placing a project among projects.
    #[serde(rename = "project.move")]
    ProjectMove,
    /// Placing a tab among an agent's tabs.
    #[serde(rename = "tab.move")]
    TabMove,
    /// Choosing how the sidebar sorts its rows.
    #[serde(rename = "sidebar.sort")]
    SidebarSort,
    /// A change whose `config.toml` write outlasted its caller's wait, followed
    /// until that write ends.
    #[serde(rename = "config.write")]
    ConfigWrite,
}

impl OperationKind {
    /// What dux is doing while a record of this kind runs, as a refusal names
    /// it: "dux is still {this}".
    pub(crate) fn running_phrase(self) -> &'static str {
        match self {
            Self::ProjectAdd => "adding a project",
            Self::ProjectRemove => "removing a project",
            Self::ProjectSetBase => "changing a project's base branch",
            Self::ProjectPull => "pulling a project",
            Self::ProjectCheckoutDefault => "checking out a project's default branch",
            Self::AgentCreate => "creating an agent",
            Self::AgentRename => "renaming an agent",
            Self::AgentDelete => "deleting an agent",
            Self::AgentStop => "stopping an agent",
            Self::AgentStart => "starting an agent",
            Self::AgentRecreate => "recreating an agent's working copy",
            Self::StartupRerun => "rerunning a startup command",
            Self::AgentPush => "pushing an agent's branch",
            Self::AgentPull => "pulling an agent's branch",
            Self::TabCreate => "opening a tab",
            Self::TabClose => "closing a tab",
            Self::TabStart => "starting a tab",
            Self::TabStop => "stopping a tab",
            Self::TabNewConversation => "starting a new conversation in a tab",
            Self::TabMakeFirst => "making a tab the first tab",
            Self::TerminalCreate => "opening a terminal",
            Self::TerminalClose => "closing a terminal",
            Self::MacroSet => "saving a macro",
            Self::MacroRemove => "removing a macro",
            Self::EnvSet => "saving a global environment variable",
            Self::EnvRemove => "removing a global environment variable",
            Self::ConfigReload => "reloading the config",
            Self::PrAttach => "attaching a pull request",
            Self::PrDetach => "detaching a pull request",
            Self::PrHide => "hiding a pull request",
            Self::PrShow => "showing a pull request again",
            Self::PrSort => "sorting pull requests",
            Self::PrMove => "moving a pull request",
            Self::SidebarMove => "moving a row in the sidebar",
            Self::ProjectMove => "moving a project",
            Self::TabMove => "moving a tab",
            Self::SidebarSort => "sorting the sidebar",
            Self::ConfigWrite => "writing an earlier change to config.toml",
        }
    }
}

/// Whether a recorded wire command stamps its operation's key onto a status
/// that has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyStamp {
    Stamp,
    Leave,
}

/// How a launch a record waits on ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchEnded {
    /// The provider came up.
    Launched,
    /// It did not.
    Failed,
}

/// How a record holds an admission key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldMode {
    /// Nothing else may change the thing while this is held.
    Exclusive,
    /// Other shared holds may sit beside this one; an exclusive one may not.
    Shared,
}

/// One admission key and how it is held or wanted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    /// The admission key.
    pub key: crate::engine::InFlightKey,
    /// Whether the key is held alone or beside other shared holds.
    pub mode: HoldMode,
}

impl Hold {
    /// A hold nothing else may share.
    pub fn exclusive(key: crate::engine::InFlightKey) -> Self {
        Self {
            key,
            mode: HoldMode::Exclusive,
        }
    }

    /// A hold other shared holds may sit beside.
    pub fn shared(key: crate::engine::InFlightKey) -> Self {
        Self {
            key,
            mode: HoldMode::Shared,
        }
    }

    fn conflicts_with(&self, other: &Hold) -> bool {
        self.key == other.key
            && (self.mode == HoldMode::Exclusive || other.mode == HoldMode::Exclusive)
    }
}

/// A change refused because an operation still running holds what it wants.
/// Its sentence names that operation and its id, which a client can follow at
/// `GET /api/v1/operations/{id}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InTheWay {
    /// The running operation's id.
    pub id: String,
    /// What kind of change it is.
    pub kind: OperationKind,
}

/// The engine's refusal of a create while another create or fork is running.
/// It names no operation: a client that waits for the other one reads its id
/// from the route's answer instead.
pub const CREATE_IN_FLIGHT_REFUSAL: &str = "An agent is already being created or forked.";

/// Opening phrase shared by [`InTheWay`] and [`project_change_still_saving`].
const IN_THE_WAY_LEAD: &str = "Another change is still running here";

impl std::fmt::Display for InTheWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.kind == OperationKind::ConfigWrite {
            return write!(
                f,
                "{IN_THE_WAY_LEAD}: an earlier change to the same thing is still being written to \
                 config.toml (operation {}), so dux did not make this one. Try again once dux says \
                 that write has ended.",
                self.id
            );
        }
        write!(
            f,
            "{IN_THE_WAY_LEAD}: dux is still {} (operation {}), so it did not start this one. \
             Try again once that operation finishes.",
            self.kind.running_phrase(),
            self.id
        )
    }
}

impl std::error::Error for InTheWay {}

/// The refusal of a change to a project while an earlier change to it is still
/// being saved, before any record follows that one.
pub(crate) fn project_change_still_saving() -> String {
    format!(
        "{IN_THE_WAY_LEAD}: an earlier change to this project is still being saved, so dux did \
         not make this one. Try again once dux says that change has ended."
    )
}

/// Where a record stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationState {
    /// The work is still running.
    Running,
    /// Everything the change set out to do was done.
    Succeeded,
    /// Nothing the change set out to do was done.
    Failed,
    /// Some of it was done and some was not; the parts say which.
    Partial,
    /// Still running past the policy's `unknown_after`. Not an outcome: the
    /// record stays open and finishes with the real one.
    Unknown,
}

impl OperationState {
    /// Whether the record has an outcome. `Unknown` has none yet.
    pub fn is_final(self) -> bool {
        !matches!(self, OperationState::Running | OperationState::Unknown)
    }
}

/// Which piece of a change a part reports on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    /// An agent's worktree.
    Worktree,
    /// An agent's branch.
    Branch,
}

/// What became of one piece of a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PartOutcome {
    /// A worktree taken off disk.
    Removed,
    /// A worktree checked out again where its gone folder was.
    Recreated,
    /// Left where it was, because nobody asked for it to go or it was not
    /// dux's to remove.
    Kept,
    /// A branch git deleted.
    Deleted,
    /// A branch, or a worktree, that was already gone.
    AlreadyGone,
    /// A branch git refused to delete; it is still there.
    Refused,
    /// A removal that was tried and did not happen.
    Failed,
}

impl PartOutcome {
    fn done(self) -> bool {
        matches!(
            self,
            PartOutcome::Removed
                | PartOutcome::Recreated
                | PartOutcome::Deleted
                | PartOutcome::AlreadyGone
        )
    }

    fn missed(self) -> bool {
        matches!(self, PartOutcome::Refused | PartOutcome::Failed)
    }
}

/// One piece of a change and what became of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OperationPart {
    /// Which piece of the change this is.
    pub part: PartKind,
    /// The worktree's path or the branch's name.
    pub subject: String,
    /// What became of it.
    pub outcome: PartOutcome,
    /// Why, when it was refused or failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The facts a change reports beside its sentence: the ids it created and
/// removed, and what became of each piece.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OperationNotes {
    /// The ids the change created.
    pub created: Vec<String>,
    /// The ids the change removed.
    pub removed: Vec<String>,
    /// What became of each piece of the change.
    pub parts: Vec<OperationPart>,
}

impl OperationNotes {
    /// Whether there is nothing to report.
    pub fn is_empty(&self) -> bool {
        self.created.is_empty() && self.removed.is_empty() && self.parts.is_empty()
    }

    fn merge(&mut self, other: OperationNotes) {
        for id in other.created {
            if !self.created.contains(&id) {
                self.created.push(id);
            }
        }
        for id in other.removed {
            if !self.removed.contains(&id) {
                self.removed.push(id);
            }
        }
        self.parts.extend(other.parts);
    }

    /// The outcome these notes and a final of `tone` add up to.
    fn settle(&self, tone: StatusTone) -> OperationState {
        let missed = self.parts.iter().any(|p| p.outcome.missed())
            || matches!(tone, StatusTone::Warning | StatusTone::Error);
        if !missed {
            return OperationState::Succeeded;
        }
        let did = !self.created.is_empty()
            || !self.removed.is_empty()
            || self.parts.iter().any(|p| p.outcome.done());
        if did {
            OperationState::Partial
        } else {
            OperationState::Failed
        }
    }
}

/// How long a record may run before it reads as unknown, and how long a
/// finished one is kept; fixed when the record opens, so a reload affects only later ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationPolicy {
    /// How long a record may run before it reads as unknown.
    pub unknown_after: Duration,
    /// How long a finished record is kept.
    pub retention: Duration,
}

impl OperationPolicy {
    pub(crate) fn from_server(server: &crate::config::ServerConfig) -> Self {
        Self {
            unknown_after: Duration::from_secs(server.operation_unknown_after_seconds),
            retention: Duration::from_secs(server.operation_retention_seconds),
        }
    }
}

/// A record as a client reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OperationView {
    /// The record's id.
    pub id: String,
    /// What kind of change it follows.
    pub kind: OperationKind,
    /// Where it stands.
    pub state: OperationState,
    /// The final's sentence; while the change runs, or past its unknown
    /// threshold, what it said meanwhile, else empty; empty too for a change
    /// that ended without one.
    pub message: String,
    /// The parts `message` was built from, as the status stream carries them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<ProseSegment>>,
    /// The ids the change created.
    pub created: Vec<String>,
    /// The ids the change removed.
    pub removed: Vec<String>,
    /// What became of each piece of the change.
    pub parts: Vec<OperationPart>,
    /// Why the change failed, when dux can say more than the state does: a
    /// failure for something in the way can succeed when asked again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<crate::answer::Reason>,
}

/// The key a tab create or start waits on, finished by that tab's launch report.
/// Not a status key: every launch of a tab shares one, so it cannot name a request.
pub fn launch_binding_key(tab_id: &str) -> String {
    format!("launch:{tab_id}")
}

/// The key a failed launch of an agent's first tab moves its waiting records to:
/// that failure is reported by agent, and a promotion may move the first slot first.
pub(crate) fn launch_failure_key(session_id: &str) -> String {
    format!("launch-failed:{session_id}")
}

/// What a record waiting for a config reload waits on. Not a status key: the
/// reload's own statuses do not end it; only its owner saying how it ended does.
const RELOAD_KEY_PREFIX: &str = "reload-epoch:";

/// A reload's outcome with the listener changes that went wrong folded in:
/// a reload that applied becomes partial, and the sentence names each.
fn merge_listener_problems(
    state: OperationState,
    message: &str,
    problems: &mut Vec<String>,
) -> (OperationState, String) {
    let problems = std::mem::take(problems);
    if problems.is_empty() {
        return (state, message.to_string());
    }
    let state = match state {
        OperationState::Succeeded => OperationState::Partial,
        other => other,
    };
    let message = format!(
        "{message} The listener changes this reload asked for did not all work: {}",
        problems.join(" ")
    );
    (state, message)
}

fn reload_key(epoch: u64) -> String {
    format!("{RELOAD_KEY_PREFIX}{epoch}")
}

/// A fresh record id, from the same minter as every keyed status, so an id
/// minted here can never name another change's status.
pub fn mint_operation_id() -> String {
    crate::engine::status_op::next_status_id()
}

struct End {
    state: OperationState,
    message: String,
    segments: Option<Vec<ProseSegment>>,
    /// See [`OperationView::reason`].
    reason: Option<crate::answer::Reason>,
    at: Instant,
}

struct Record {
    kind: OperationKind,
    policy: OperationPolicy,
    started: Instant,
    /// Minted when the record opens and never changed, so a [`RecordWatch`]
    /// finds the same record after a [`Operations::rekey`] moves its id.
    token: u64,
    /// The key whose final finishes this record, while it runs.
    awaiting: Option<String>,
    notes: OperationNotes,
    end: Option<End>,
    /// The admission keys this record holds. Read only while `end` is `None`,
    /// so finishing the record is what releases them.
    holds: Vec<Hold>,
    /// The agent a delete is removing, as it looked when the delete started, so
    /// a client's list can show it as being removed after it leaves the workspace.
    removing: Option<Box<crate::viewmodel::SessionView>>,
    /// Kept past its retention until then: a request sent again under the
    /// same idempotency key answers from it.
    kept_until: Option<Instant>,
    /// What the record says while it runs, and the parts it was built from.
    said: Option<(String, Option<Vec<ProseSegment>>)>,
    /// What the record's end says after its own sentence.
    closing: Option<String>,
}

impl Record {
    fn end_as(
        &mut self,
        state: OperationState,
        message: &str,
        segments: Option<&[ProseSegment]>,
        now: Instant,
    ) {
        let mut end = End {
            state,
            message: message.to_string(),
            segments: segments.map(<[ProseSegment]>::to_vec),
            reason: None,
            at: now,
        };
        if let Some(closing) = &self.closing {
            close_end(&mut end, self.said.as_ref(), closing);
        }
        self.end = Some(end);
        self.awaiting = None;
    }
}

/// `end` followed by `closing`, or, when `end` says nothing, by what the
/// record said while it ran, which already carries the closing.
fn close_end(end: &mut End, said: Option<&(String, Option<Vec<ProseSegment>>)>, closing: &str) {
    if end.message.is_empty() {
        if let Some((message, segments)) = said {
            end.message.clone_from(message);
            end.segments.clone_from(segments);
        }
        return;
    }
    if closing.is_empty() {
        return;
    }
    let tail = if end.message.ends_with(['.', '!', '?']) {
        closing.to_string()
    } else {
        format!(".{closing}")
    };
    end.message.push_str(&tail);
    end.segments = end.segments.take().map(|segments| {
        crate::prose::Prose::from_segments(segments)
            .text(&tail)
            .into_segments()
    });
}

#[derive(Default)]
struct Registry {
    records: HashMap<String, Record>,
    next_token: u64,
    /// The reload whose barrier is open, or the next to open; a record asked for
    /// while one is already reading follows the epoch after it.
    reload_epoch: u64,
    /// The epochs whose barrier has closed and whose owner has not yet said
    /// how it ended, oldest first.
    reloads_closed: std::collections::VecDeque<u64>,
    /// Listener changes a reload set off that have not ended.
    listener_pending: u32,
    /// How listener changes that ended went wrong, until a reload's outcome
    /// takes them.
    listener_problems: Vec<String>,
    /// Reloads whose owner has spoken but whose listener changes have not all
    /// ended: their epoch, state and sentence.
    held_reloads: Vec<(u64, OperationState, String)>,
    /// The status key of the create holding the one-create-at-a-time guard.
    create_guard: Option<String>,
}

impl Registry {
    fn prune(&mut self, now: Instant) {
        self.records.retain(|_, record| match &record.end {
            Some(end) => {
                now.saturating_duration_since(end.at) < record.policy.retention
                    || record.kept_until.is_some_and(|until| now < until)
            }
            None => true,
        });
    }

    /// The running records a final under `key` finishes: those waiting on it.
    fn awaiting(&mut self, key: &str) -> impl Iterator<Item = &mut Record> {
        self.records
            .values_mut()
            .filter(move |record| record.end.is_none() && record.awaiting.as_deref() == Some(key))
    }
}

/// One record, followed by what it was opened as rather than by its id,
/// which a rekey may change. See [`Operations::watch`].
#[derive(Clone)]
pub struct RecordWatch {
    operations: Operations,
    token: u64,
}

impl std::fmt::Debug for RecordWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RecordWatch").field(&self.token).finish()
    }
}

impl RecordWatch {
    /// Whether the record is still open: running, or unknown with the work not
    /// yet ended. A discarded or pruned record is not.
    pub(crate) fn is_open(&self) -> bool {
        self.operations.with(|registry| {
            registry
                .records
                .values()
                .any(|record| record.token == self.token && record.end.is_none())
        })
    }
}

/// The registry. Every clone is the same registry. A poisoned lock is
/// recovered, so a panic elsewhere never takes a client's answer down with it.
#[derive(Clone, Default)]
pub struct Operations(Arc<Mutex<Registry>>);

impl std::fmt::Debug for Operations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Operations")
            .field(&self.with(|r| r.records.len()))
            .finish()
    }
}

impl Operations {
    fn with<T>(&self, f: impl FnOnce(&mut Registry) -> T) -> T {
        let mut guard = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut guard)
    }

    /// How many records are held, running and finished. For tests and
    /// diagnostics: a leak shows up here as a number that only grows.
    pub fn len(&self) -> usize {
        self.with(|registry| registry.records.len())
    }

    /// Whether no records are held.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Open a running record under `id`, waiting on a final keyed `id`.
    pub fn open(&self, id: &str, kind: OperationKind, policy: OperationPolicy, now: Instant) {
        self.with(|registry| {
            registry.prune(now);
            registry.next_token += 1;
            let token = registry.next_token;
            registry.records.insert(
                id.to_string(),
                Record {
                    kind,
                    policy,
                    started: now,
                    token,
                    awaiting: Some(id.to_string()),
                    notes: OperationNotes::default(),
                    end: None,
                    holds: Vec::new(),
                    removing: None,
                    kept_until: None,
                    said: None,
                    closing: None,
                },
            );
        });
    }

    /// Have record `id`, while it runs, say `message`, built from `segments`
    /// and ending with `closing`; its end says its own sentence followed by
    /// `closing`, or `message` when its own says nothing. A record that has
    /// already ended takes the closing now.
    pub fn say_with_closing(
        &self,
        id: &str,
        message: &str,
        segments: Option<&[ProseSegment]>,
        closing: &str,
    ) {
        self.with(|registry| {
            let Some(record) = registry.records.get_mut(id) else {
                return;
            };
            if record.closing.is_some() {
                return;
            }
            record.said = Some((message.to_string(), segments.map(<[ProseSegment]>::to_vec)));
            record.closing = Some(closing.to_string());
            if let Some(end) = &mut record.end {
                close_end(end, record.said.as_ref(), closing);
            }
        });
    }

    /// Keep record `id` until `until` even when its retention ends sooner, so
    /// what points at it for that long finds it.
    pub fn keep_until(&self, id: &str, until: Instant) {
        self.with(|registry| {
            if let Some(record) = registry.records.get_mut(id) {
                record.kept_until = Some(record.kept_until.map_or(until, |kept| kept.max(until)));
            }
        });
    }

    /// Admits a change that wants `wants` and, under the same lock, adds `takes`
    /// to `record`'s holds; with no record (`None`) nothing is held past the call.
    ///
    /// # Errors
    ///
    /// [`InTheWay`] naming the earliest-started open record that holds any of
    /// `wants` in a conflicting mode.
    pub fn admit(
        &self,
        record: Option<&str>,
        wants: &[Hold],
        takes: &[Hold],
    ) -> Result<(), InTheWay> {
        self.with(|registry| {
            let blocker = registry
                .records
                .iter()
                .filter(|(id, held)| held.end.is_none() && Some(id.as_str()) != record)
                .filter(|(_, held)| {
                    held.holds
                        .iter()
                        .any(|hold| wants.iter().any(|want| want.conflicts_with(hold)))
                })
                // A write still running is named over the change that started it.
                .min_by_key(|(_, held)| (held.kind != OperationKind::ConfigWrite, held.started));
            if let Some((id, held)) = blocker {
                return Err(InTheWay {
                    id: id.clone(),
                    kind: held.kind,
                });
            }
            if let Some(own) = record.and_then(|id| registry.records.get_mut(id))
                && own.end.is_none()
            {
                own.holds.extend_from_slice(takes);
            }
            Ok(())
        })
    }

    /// Add `hold` to the records waiting on `key` or whose id it is: a change
    /// that made a thing holds it from then on.
    pub fn hold(&self, key: &str, hold: &Hold) {
        self.with(|registry| {
            for (id, record) in &mut registry.records {
                if record.end.is_none()
                    && (id.as_str() == key || record.awaiting.as_deref() == Some(key))
                    && !record.holds.contains(hold)
                {
                    record.holds.push(hold.clone());
                }
            }
        });
    }

    /// Keep `view` on record `id` as the agent it is removing.
    pub fn set_removing(&self, id: &str, view: crate::viewmodel::SessionView) {
        self.with(|registry| {
            if let Some(record) = registry.records.get_mut(id) {
                record.removing = Some(Box::new(view));
            }
        });
    }

    /// The agents an open record is still removing, oldest change first.
    pub fn removing_agents(&self) -> Vec<crate::viewmodel::SessionView> {
        self.with(|registry| {
            let mut open: Vec<&Record> = registry
                .records
                .values()
                .filter(|record| record.end.is_none() && record.removing.is_some())
                .collect();
            open.sort_by_key(|record| record.started);
            open.into_iter()
                .filter_map(|record| record.removing.as_deref().cloned())
                .collect()
        })
    }

    /// The open record holding `key` in any mode, if one does.
    pub fn holder_of(&self, key: &crate::engine::InFlightKey) -> Option<InTheWay> {
        self.with(|registry| {
            registry
                .records
                .iter()
                .filter(|(_, record)| {
                    record.end.is_none() && record.holds.iter().any(|hold| &hold.key == key)
                })
                .min_by_key(|(_, record)| record.started)
                .map(|(id, record)| InTheWay {
                    id: id.clone(),
                    kind: record.kind,
                })
        })
    }

    /// Whether an open record holds, in any mode, a key `matches` accepts.
    pub fn any_holds(&self, matches: impl Fn(&crate::engine::InFlightKey) -> bool) -> bool {
        self.with(|registry| {
            registry.records.values().any(|record| {
                record.end.is_none() && record.holds.iter().any(|hold| matches(&hold.key))
            })
        })
    }

    /// Note that the create the engine started under the status key `key` holds
    /// the one-create-at-a-time guard, until [`Self::clear_create_guard`].
    pub fn set_create_guard(&self, key: &str) {
        self.with(|registry| registry.create_guard = Some(key.to_string()));
    }

    /// The guard's create ended.
    pub(crate) fn clear_create_guard(&self) {
        self.with(|registry| registry.create_guard = None);
    }

    /// The id of the open record following the create that holds the guard,
    /// or `None` when nothing holds it or no record follows that create (one a
    /// terminal UI started has none).
    pub fn create_guard_record(&self) -> Option<String> {
        self.with(|registry| {
            let key = registry.create_guard.as_deref()?;
            registry
                .records
                .iter()
                .filter(|(id, record)| {
                    record.end.is_none()
                        && (id.as_str() == key || record.awaiting.as_deref() == Some(key))
                })
                .min_by_key(|(_, record)| record.started)
                .map(|(id, _)| id.clone())
        })
    }

    /// A watch on the record `id` that keeps finding it after a rekey, or
    /// `None` when there is no such record.
    pub fn watch(&self, id: &str) -> Option<RecordWatch> {
        self.with(|registry| registry.records.get(id).map(|record| record.token))
            .map(|token| RecordWatch {
                operations: self.clone(),
                token,
            })
    }

    /// Forget a record whose change was refused before it started.
    pub fn discard(&self, id: &str) {
        self.with(|registry| {
            registry.records.remove(id);
        });
    }

    /// Move a record to a new id, before anybody was told the old one. A
    /// record waiting on its own id waits on the new one. `false`, moving
    /// nothing, when a record already has the new id.
    pub(crate) fn rekey(&self, from: &str, to: &str) -> bool {
        self.with(|registry| {
            if registry.records.contains_key(to) {
                return false;
            }
            if let Some(mut record) = registry.records.remove(from) {
                if record.awaiting.as_deref() == Some(from) {
                    record.awaiting = Some(to.to_string());
                }
                registry.records.insert(to.to_string(), record);
            }
            true
        })
    }

    /// Make the running record `id` wait on a final under `key` instead.
    pub fn await_key(&self, id: &str, key: &str) {
        self.with(|registry| {
            if let Some(record) = registry.records.get_mut(id)
                && record.end.is_none()
            {
                record.awaiting = Some(key.to_string());
            }
        });
    }

    /// Make the running record `id` wait for the next reload to read the file:
    /// the open barrier's, or with `queued` (one is already reading) its follow-up.
    pub fn await_reload(&self, id: &str, slot: crate::engine::ReloadSlot) {
        let queued = slot == crate::engine::ReloadSlot::AfterTheRunningOne;
        self.with(|registry| {
            let key = reload_key(registry.reload_epoch + u64::from(queued));
            if let Some(record) = registry.records.get_mut(id)
                && record.end.is_none()
            {
                record.awaiting = Some(key);
            }
        });
    }

    /// Whether the running record `id` waits for a config reload.
    pub(crate) fn awaits_reload(&self, id: &str) -> bool {
        self.with(|registry| {
            registry
                .records
                .get(id)
                .and_then(|record| record.awaiting.as_deref())
                .is_some_and(|key| key.starts_with(RELOAD_KEY_PREFIX))
        })
    }

    /// The reload whose barrier was open has closed; its owner reports how it
    /// ended through [`Self::finish_reload`].
    pub fn reload_closed(&self) {
        self.with(|registry| {
            let closed = registry.reload_epoch;
            registry.reloads_closed.push_back(closed);
            registry.reload_epoch += 1;
        });
    }

    /// The owner of the oldest closed reload says how it ended. Its records finish
    /// now, or once the listener changes it set off have ended.
    pub(crate) fn finish_reload(&self, state: OperationState, message: &str, now: Instant) {
        let (closed, waiting) = self.with(|registry| {
            let closed = registry.reloads_closed.pop_front();
            let waiting = registry.listener_pending > 0;
            if let (Some(epoch), true) = (closed, waiting) {
                registry
                    .held_reloads
                    .push((epoch, state, message.to_string()));
            }
            (closed, waiting)
        });
        if let Some(epoch) = closed
            && !waiting
        {
            let (state, message) = self.with(|registry| {
                merge_listener_problems(state, message, &mut registry.listener_problems)
            });
            self.finish_awaiting_as(&reload_key(epoch), state, &message, None, now);
        }
    }

    /// The reload being applied started a listener change that ends later; pair
    /// it with [`Self::listener_change_done`].
    pub fn listener_change_started(&self) {
        self.with(|registry| registry.listener_pending += 1);
    }

    /// A listener change the reload asked for was refused before it started.
    pub fn listener_change_failed(&self, problem: String) {
        self.with(|registry| registry.listener_problems.push(problem));
    }

    /// A listener change ended, with `problem` saying how when it did not work.
    /// When the last one ends, the reloads that waited for them finish.
    pub fn listener_change_done(&self, problem: Option<String>, now: Instant) {
        let released = self.with(|registry| {
            registry.listener_pending = registry.listener_pending.saturating_sub(1);
            registry.listener_problems.extend(problem);
            if registry.listener_pending > 0 || registry.held_reloads.is_empty() {
                return Vec::new();
            }
            let held = std::mem::take(&mut registry.held_reloads);
            let problems = std::mem::take(&mut registry.listener_problems);
            held.into_iter()
                .map(|(epoch, state, message)| {
                    let mut own = problems.clone();
                    (epoch, merge_listener_problems(state, &message, &mut own))
                })
                .collect()
        });
        for (epoch, (state, message)) in released {
            self.finish_awaiting_as(&reload_key(epoch), state, &message, None, now);
        }
    }

    /// The reload about to read the file could not start because something was
    /// in the way: its waiting records fail with `message` for that reason, and
    /// a later reload never completes them.
    pub(crate) fn fail_reload(&self, message: &str, now: Instant) {
        self.with(|registry| {
            let key = reload_key(registry.reload_epoch);
            registry.reload_epoch += 1;
            for record in registry.awaiting(&key) {
                record.end_as(OperationState::Failed, message, None, now);
                if let Some(end) = &mut record.end {
                    end.reason = Some(crate::answer::Reason::InTheWay);
                }
            }
        });
    }

    /// Every record waiting on `from` now waits on `to`: the work behind
    /// `from` handed its outcome to a later operation.
    pub(crate) fn hand_off(&self, from: &str, to: &str) {
        self.with(|registry| {
            for record in registry.awaiting(from) {
                record.awaiting = Some(to.to_string());
            }
        });
    }

    /// Add facts to the records waiting on `key`, or to the record whose id it
    /// is.
    pub fn note(&self, key: &str, notes: &OperationNotes) {
        if notes.is_empty() {
            return;
        }
        self.with(|registry| {
            let ids: Vec<String> = registry
                .records
                .iter()
                .filter(|(id, record)| {
                    id.as_str() == key
                        || (record.end.is_none() && record.awaiting.as_deref() == Some(key))
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(record) = registry.records.get_mut(&id) {
                    record.notes.merge(notes.clone());
                }
            }
        });
    }

    /// Take `id` back out of what the records waiting on `key` created: the
    /// change made it and then lost it before it ended.
    pub(crate) fn retract_created(&self, key: &str, id: &str) {
        self.with(|registry| {
            for record in registry.awaiting(key) {
                record.notes.created.retain(|created| created != id);
            }
        });
    }

    /// A final of `tone` landed under `key`: finish every record waiting on
    /// it, its state settled from the tone and the record's notes.
    pub fn finish_by_key(
        &self,
        key: &str,
        tone: StatusTone,
        message: &str,
        segments: Option<&[ProseSegment]>,
        now: Instant,
    ) {
        self.with(|registry| {
            for record in registry.awaiting(key) {
                let state = record.notes.settle(tone);
                record.end_as(state, message, segments, now);
            }
        });
    }

    /// Finish every record waiting on `key` with a state its completion point
    /// knows better than a status tone can say.
    pub(crate) fn finish_awaiting_as(
        &self,
        key: &str,
        state: OperationState,
        message: &str,
        segments: Option<&[ProseSegment]>,
        now: Instant,
    ) {
        self.with(|registry| {
            for record in registry.awaiting(key) {
                record.end_as(state, message, segments, now);
            }
        });
    }

    /// Finish record `id` itself, with a final of `tone`.
    pub fn finish(
        &self,
        id: &str,
        tone: StatusTone,
        message: &str,
        segments: Option<&[ProseSegment]>,
        now: Instant,
    ) {
        self.with(|registry| {
            if let Some(record) = registry.records.get_mut(id)
                && record.end.is_none()
            {
                let state = record.notes.settle(tone);
                record.end_as(state, message, segments, now);
            }
        });
    }

    /// Forget the finished records whose retention has passed by `now`.
    pub fn prune(&self, now: Instant) {
        self.with(|registry| registry.prune(now));
    }

    /// The record `id` as a client reads it at `now`, or `None` when there is
    /// none (never opened, or finished longer ago than its retention).
    pub fn view(&self, id: &str, now: Instant) -> Option<OperationView> {
        self.prune(now);
        self.peek(id, now)
    }

    /// [`Self::view`] without pruning first, so a snapshot taken where the change
    /// ended holds whatever the retention is.
    pub fn peek(&self, id: &str, now: Instant) -> Option<OperationView> {
        self.with(|registry| {
            let record = registry.records.get(id)?;
            let (state, message, segments, reason) = if let Some(end) = &record.end {
                (
                    end.state,
                    end.message.clone(),
                    end.segments.clone(),
                    end.reason,
                )
            } else {
                let state = if now.saturating_duration_since(record.started)
                    >= record.policy.unknown_after
                {
                    OperationState::Unknown
                } else {
                    OperationState::Running
                };
                match &record.said {
                    Some((message, segments)) => (state, message.clone(), segments.clone(), None),
                    None => (state, String::new(), None, None),
                }
            };
            Some(OperationView {
                id: id.to_string(),
                kind: record.kind,
                state,
                message,
                segments,
                created: record.notes.created.clone(),
                removed: record.notes.removed.clone(),
                parts: record.notes.parts.clone(),
                reason,
            })
        })
    }
}

/// The ids a change can create or remove, as they stood at one moment.
struct IdSnapshot {
    projects: Vec<String>,
    sessions: Vec<String>,
    terminals: Vec<String>,
}

impl IdSnapshot {
    fn of(engine: &crate::engine::Engine) -> Self {
        let mut terminals: Vec<String> = engine.companion_terminals.keys().cloned().collect();
        terminals.sort();
        Self {
            projects: engine.projects.iter().map(|p| p.id.clone()).collect(),
            sessions: engine.sessions.iter().map(|s| s.id.clone()).collect(),
            terminals,
        }
    }

    /// What appeared and what went between `self` and `after`.
    fn changes_to(&self, after: &IdSnapshot) -> OperationNotes {
        let mut notes = OperationNotes::default();
        for (before, now) in [
            (&self.projects, &after.projects),
            (&self.sessions, &after.sessions),
            (&self.terminals, &after.terminals),
        ] {
            notes
                .created
                .extend(now.iter().filter(|id| !before.contains(id)).cloned());
            notes
                .removed
                .extend(before.iter().filter(|id| !now.contains(id)).cloned());
        }
        notes
    }
}

/// Whether settling may adopt a minted key as the record's id (only before
/// anybody was told the id), and stamp the id on a keyless final.
#[derive(Clone, Copy)]
struct Settle {
    may_rekey: bool,
    stamp_key: bool,
}

/// The key a dispatched command's work is still running under, if it is: the
/// create op it minted, or the key of the busy it answered with.
fn running_key(outcome: &crate::wire::WireCommandOutcome) -> Option<String> {
    // A change whose `config.toml` write still runs is not saved until that write ends.
    outcome
        .created_op_id
        .clone()
        .or_else(|| outcome.still_writing_key.clone())
        .or_else(|| {
            outcome
                .status
                .as_ref()
                .filter(|status| StatusTone::from_wire(&status.tone) == StatusTone::Busy)
                .and_then(|status| status.key.clone())
        })
}

/// Why a part of a worktree the person made was kept, in an operation record.
pub(crate) const PERSONS_OWN_WORKTREE: &str = "a worktree you made, which dux never removes";

/// What an agent delete did to the worktree and its branches, from the
/// removal the delete reports.
pub(crate) fn agent_delete_parts(
    directory: &str,
    branch: &str,
    initial_branch: &str,
    removal: &crate::engine::WorktreeRemoval,
) -> Vec<OperationPart> {
    use crate::engine::{RemovedBranches, WorktreeRemoval};
    let worktree = |outcome| OperationPart {
        part: PartKind::Worktree,
        subject: directory.to_string(),
        outcome,
        reason: None,
    };
    let branch_part = |name: &str, deletion: &crate::git::BranchDeletion| OperationPart {
        part: PartKind::Branch,
        subject: name.to_string(),
        outcome: match deletion {
            crate::git::BranchDeletion::Deleted => PartOutcome::Deleted,
            crate::git::BranchDeletion::AlreadyGone => PartOutcome::AlreadyGone,
            crate::git::BranchDeletion::Refused { .. } => PartOutcome::Refused,
        },
        reason: deletion.refused_reason().map(str::to_string),
    };
    let kept_branch = || OperationPart {
        part: PartKind::Branch,
        subject: branch.to_string(),
        outcome: PartOutcome::Kept,
        reason: None,
    };
    match removal {
        WorktreeRemoval::NothingToRemove { .. } => Vec::new(),
        WorktreeRemoval::KeptAsYours { .. } => {
            let yours = || Some(PERSONS_OWN_WORKTREE.to_string());
            let mut parts = vec![OperationPart {
                reason: yours(),
                ..worktree(PartOutcome::Kept)
            }];
            if !branch.is_empty() {
                parts.push(OperationPart {
                    reason: yours(),
                    ..kept_branch()
                });
            }
            parts
        }
        WorktreeRemoval::PreservedShared
        | WorktreeRemoval::PreservedOrphan
        | WorktreeRemoval::SkippedForSiblings => {
            let mut parts = vec![worktree(PartOutcome::Kept)];
            if !branch.is_empty() {
                parts.push(kept_branch());
            }
            parts
        }
        WorktreeRemoval::Performed {
            branches: RemovedBranches::Kept(_),
        } => vec![worktree(PartOutcome::Removed), kept_branch()],
        WorktreeRemoval::Performed {
            branches: RemovedBranches::Outcomes(outcomes),
        } => {
            let mut parts = vec![worktree(PartOutcome::Removed)];
            parts.extend(outcomes.iter().map(branch_outcome_part));
            parts
        }
        WorktreeRemoval::Performed {
            branches: RemovedBranches::Deleted(result),
        } => {
            let mut parts = vec![
                worktree(PartOutcome::Removed),
                branch_part(branch, &result.branch),
            ];
            if let Some(initial) = &result.initial_branch {
                parts.push(branch_part(initial_branch, initial));
            }
            parts
        }
    }
}

/// The part of a delete that says what became of one branch.
pub(crate) fn branch_outcome_part(outcome: &crate::branch_history::BranchOutcome) -> OperationPart {
    use crate::branch_history::BranchFate;
    let (outcome_kind, reason) = match &outcome.fate {
        BranchFate::Deleted => (PartOutcome::Deleted, None),
        BranchFate::AlreadyGone => (PartOutcome::AlreadyGone, None),
        BranchFate::Refused { reason } => (PartOutcome::Refused, Some(reason.clone())),
        BranchFate::Moved => (
            PartOutcome::Kept,
            Some("it moved after the dialog read it".to_string()),
        ),
        BranchFate::Kept(because) => (PartOutcome::Kept, Some(because.reason())),
    };
    OperationPart {
        part: PartKind::Branch,
        subject: outcome.name.clone(),
        outcome: outcome_kind,
        reason,
    }
}

/// What an agent delete whose worktree removal failed left behind: the
/// worktree, still on disk, and its branch, never reached.
pub(crate) fn agent_delete_failure_parts(
    directory: &str,
    branch: &str,
    reason: &str,
) -> Vec<OperationPart> {
    agent_delete_kept_worktree_parts(directory, branch, PartOutcome::Failed, reason)
}

/// The parts of an agent delete whose worktree at `directory` was kept for `reason`, said as
/// `said`, or was already gone: the worktree, and each branch as `branches` says when the
/// removal handled them itself, else the branch it was on, kept.
pub(crate) fn agent_delete_kept_parts(
    directory: &str,
    branch: &str,
    reason: &str,
    said: crate::engine::KeptSaid,
    branches: &[crate::branch_history::BranchOutcome],
) -> Vec<OperationPart> {
    if branches.is_empty() && said == crate::engine::KeptSaid::WhyKept {
        return agent_delete_kept_worktree_parts(directory, branch, PartOutcome::Kept, reason);
    }
    let mut parts = vec![left_worktree_part(directory, reason, said)];
    if branches.is_empty() && !branch.is_empty() {
        parts.push(OperationPart {
            part: PartKind::Branch,
            subject: branch.to_string(),
            outcome: PartOutcome::Kept,
            reason: None,
        });
    }
    parts.extend(branches.iter().map(branch_outcome_part));
    parts
}

/// The part of a delete that left the worktree at `directory` as it is, for `reason`, said as
/// `said`: already gone, or kept.
pub(crate) fn left_worktree_part(
    directory: &str,
    reason: &str,
    said: crate::engine::KeptSaid,
) -> OperationPart {
    match said {
        crate::engine::KeptSaid::AlreadyGone => OperationPart {
            part: PartKind::Worktree,
            subject: directory.to_string(),
            outcome: PartOutcome::AlreadyGone,
            reason: None,
        },
        crate::engine::KeptSaid::WhyKept | crate::engine::KeptSaid::Whole => OperationPart {
            part: PartKind::Worktree,
            subject: directory.to_string(),
            outcome: PartOutcome::Kept,
            reason: Some(reason.to_string()),
        },
    }
}

/// The parts of an agent delete that left its worktree at `directory`, with
/// `outcome` and `reason`, and the branch it was on.
fn agent_delete_kept_worktree_parts(
    directory: &str,
    branch: &str,
    outcome: PartOutcome,
    reason: &str,
) -> Vec<OperationPart> {
    let mut parts = vec![OperationPart {
        part: PartKind::Worktree,
        subject: directory.to_string(),
        outcome,
        reason: Some(reason.to_string()),
    }];
    if !branch.is_empty() {
        parts.push(OperationPart {
            part: PartKind::Branch,
            subject: branch.to_string(),
            outcome: PartOutcome::Kept,
            reason: None,
        });
    }
    parts
}

impl crate::engine::Engine {
    /// Dispatch `command` as a change a client will follow, opening its record
    /// before any of its statuses is raised; the outcome's `operation_id` names it.
    ///
    /// # Errors
    ///
    /// The command's own refusal, which leaves no record.
    pub fn apply_wire_operation(
        &mut self,
        command: crate::wire::WireCommand,
        kind: OperationKind,
    ) -> anyhow::Result<crate::wire::WireCommandOutcome> {
        self.apply_wire_followed(command, kind, KeyStamp::Stamp, None)
    }

    /// [`Self::apply_wire_operation`] for a change nobody asked to follow: the
    /// record still holds what it changes, and its statuses are left untouched.
    ///
    /// # Errors
    ///
    /// Fails as [`Self::apply_wire_operation`] does: the command is refused, in the way of a
    /// running operation, or fails to apply.
    pub fn apply_wire_recorded(
        &mut self,
        command: crate::wire::WireCommand,
        kind: OperationKind,
    ) -> anyhow::Result<crate::wire::WireCommandOutcome> {
        self.apply_wire_followed(command, kind, KeyStamp::Leave, None)
    }

    /// [`Self::apply_wire_operation`] with the record kept at least until
    /// `until` from the moment it opens, so a request sent again under the same
    /// idempotency key finds it however soon the change ends.
    ///
    /// # Errors
    ///
    /// Fails as [`Self::apply_wire_operation`] does.
    pub fn apply_wire_operation_kept(
        &mut self,
        command: crate::wire::WireCommand,
        kind: OperationKind,
        until: Instant,
    ) -> anyhow::Result<crate::wire::WireCommandOutcome> {
        self.apply_wire_followed(command, kind, KeyStamp::Stamp, Some(until))
    }

    /// [`Self::apply_wire_recorded`] with the record kept as
    /// [`Self::apply_wire_operation_kept`] keeps it.
    ///
    /// # Errors
    ///
    /// Fails as [`Self::apply_wire_operation`] does.
    pub fn apply_wire_recorded_kept(
        &mut self,
        command: crate::wire::WireCommand,
        kind: OperationKind,
        until: Instant,
    ) -> anyhow::Result<crate::wire::WireCommandOutcome> {
        self.apply_wire_followed(command, kind, KeyStamp::Leave, Some(until))
    }

    fn apply_wire_followed(
        &mut self,
        command: crate::wire::WireCommand,
        kind: OperationKind,
        stamp: KeyStamp,
        kept_until: Option<Instant>,
    ) -> anyhow::Result<crate::wire::WireCommandOutcome> {
        let stamp_key = stamp == KeyStamp::Stamp;
        let now = Instant::now();
        let provisional = mint_operation_id();
        self.open_operation(&provisional, kind);
        if let Some(until) = kept_until {
            self.operations.keep_until(&provisional, until);
        }
        if let crate::wire::WireCommand::DeleteSession { session_id, .. } = &command
            && let Some(view) = self.session_view(session_id)
        {
            self.operations.set_removing(&provisional, view);
        }
        let before = IdSnapshot::of(self);
        self.operation_in_dispatch = Some(provisional.clone());
        self.worker_busy_key = None;
        let result = self.apply_wire(command);
        let worker_busy_key = self.worker_busy_key.take();
        self.operation_in_dispatch = None;
        let mut outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                self.operations.discard(&provisional);
                return Err(error);
            }
        };
        let deferred = self
            .deferred_operations
            .iter()
            .any(|op| op.as_deref() == Some(provisional.as_str()));
        let id = if deferred || self.operations.awaits_reload(&provisional) {
            // Deferred behind a reload, or a reload itself: nothing has happened
            // yet, so the record waits for the drain or the reload's owner.
            provisional
        } else {
            self.operations
                .note(&provisional, &before.changes_to(&IdSnapshot::of(self)));
            let settled = outcome.settled.clone();
            // A change that answered with no status at all and set a command
            // worker going is still running under the busy that worker posted.
            let running = running_key(&outcome)
                .or_else(|| worker_busy_key.filter(|_| outcome.status.is_none()));
            self.settle_operation(
                &provisional,
                running,
                outcome.status.as_mut(),
                settled.as_ref(),
                Settle {
                    may_rekey: true,
                    stamp_key,
                },
                now,
            )
        };
        outcome.operation = self.operations.peek(&id, now).map(Box::new);
        outcome.operation_id = Some(id);
        Ok(outcome)
    }

    /// Run a command a config reload deferred, settling the record of the client
    /// that asked for it the way [`Self::apply_wire_operation`] would have.
    pub(crate) fn apply_deferred_operation(
        &mut self,
        command: crate::engine::Command,
        operation: Option<String>,
    ) -> anyhow::Result<crate::engine::EventReaction> {
        let Some(id) = operation else {
            return self.apply(command);
        };
        let now = Instant::now();
        let before = IdSnapshot::of(self);
        // A web project add's statuses go to the connection that asked for it.
        let caller_origin = self
            .pending_web_add_project_ops
            .get(&id)
            .map(|op| op.scope().clone())
            .map(|scope| std::mem::replace(&mut self.current_origin, scope));
        self.operation_in_dispatch = Some(id.clone());
        self.late_config_saves.begin_command();
        let mut result = self.apply(command);
        let still_writing = self.late_config_saves.command_left_writing();
        self.operation_in_dispatch = None;
        if let Some(origin) = caller_origin {
            self.current_origin = origin;
        }
        // Held back again behind a reload this drain started: nothing has
        // happened yet, so the record waits for the drain that runs it.
        if self
            .deferred_operations
            .iter()
            .any(|op| op.as_deref() == Some(id.as_str()))
        {
            return result;
        }
        if let Some(op) = self.pending_web_add_project_ops.remove(&id) {
            return Ok(self.end_deferred_web_project_add(
                &id,
                op,
                &result,
                still_writing,
                &before,
                now,
            ));
        }
        match &mut result {
            Ok(reaction) => {
                // A project add answers with its outcome alone, which says
                // nothing on a surface; the keyed final it ends on is what the
                // client that asked shows.
                let keyed_add = crate::wire::added_status_message(reaction).is_some();
                self.operations
                    .note(&id, &before.changes_to(&IdSnapshot::of(self)));
                let mut status = if keyed_add {
                    crate::wire::added_project_status(reaction)
                } else {
                    crate::wire::wire_status_from_reaction(reaction)
                };
                let settled = crate::wire::settled_final_from_reaction(reaction, status.as_ref());
                let running = still_writing.or_else(|| {
                    status
                        .as_ref()
                        .filter(|s| StatusTone::from_wire(&s.tone) == StatusTone::Busy)
                        .and_then(|s| s.key.clone())
                });
                // The client already holds the id, so a key the run mints is
                // waited on rather than taken as the id.
                self.settle_operation(
                    &id,
                    running,
                    status.as_mut(),
                    settled.as_ref(),
                    Settle {
                        may_rekey: false,
                        stamp_key: true,
                    },
                    now,
                );
                // A final said as a bare status ends the client's operation, so
                // it goes out under the operation's key, whatever its tone,
                // replacing the client's busy rather than arriving beside it.
                let ended = status.as_ref().is_some_and(|s| {
                    StatusTone::from_wire(&s.tone) != StatusTone::Busy
                        && s.key.as_deref() == Some(id.as_str())
                });
                if keyed_add && let Some(status) = status {
                    return Ok(crate::engine::EventReaction::Status(status.into_update()));
                }
                if ended {
                    stamp_status_key(reaction, &id);
                }
            }
            Err(error) => {
                self.operations
                    .finish(&id, StatusTone::Error, &format!("{error:#}"), None, now);
                return Ok(crate::engine::EventReaction::Status(
                    crate::engine::StatusUpdate::error(format!(
                        "A deferred config change failed after reload: {error:#}"
                    ))
                    .with_key(id),
                ));
            }
        }
        result
    }

    /// End a web project add a config reload put off, now that the drain ran
    /// it: its op resolves to what the add did, under its own key, and a save
    /// still being written keeps its own busy beside that final.
    fn end_deferred_web_project_add(
        &self,
        id: &str,
        op: crate::engine::HandlerStatusOp<crate::engine::WebAddProjectOutcome>,
        result: &anyhow::Result<crate::engine::EventReaction>,
        still_writing: Option<String>,
        before: &IdSnapshot,
        now: Instant,
    ) -> crate::engine::EventReaction {
        use crate::engine::{EventReaction, WebAddProjectOutcome};
        self.operations
            .note(id, &before.changes_to(&IdSnapshot::of(self)));
        let said = result
            .as_ref()
            .map_or_else(|_| Vec::new(), crate::wire::wire_statuses_from_reaction);
        let added = result.as_ref().ok().and_then(crate::wire::added_project);
        let outcome = match (&added, result) {
            (Some((_, status_message)), _) => WebAddProjectOutcome::Added {
                status_message: status_message.clone(),
            },
            (None, Ok(_)) => WebAddProjectOutcome::AddFailed {
                message: crate::wire::ProjectAddResult {
                    statuses: said.clone(),
                    added: None,
                }
                .failure(
                    &"A deferred config change failed after reload: the add did not say why."
                        .into(),
                ),
            },
            (None, Err(error)) => WebAddProjectOutcome::AddFailed {
                message: format!("A deferred config change failed after reload: {error:#}").into(),
            },
        };
        let mut ending =
            crate::wire::wire_statuses_from_reaction(&op.resolve(&outcome).into_reaction());
        let running = still_writing.filter(|_| added.is_some());
        self.settle_operation(
            id,
            running,
            ending.first_mut(),
            None,
            Settle {
                may_rekey: false,
                stamp_key: true,
            },
            now,
        );
        EventReaction::Multi(
            said.into_iter()
                .filter(|status| StatusTone::from_wire(&status.tone) == StatusTone::Busy)
                .chain(ending)
                .map(|status| EventReaction::Status(status.into_update()))
                .collect(),
        )
    }

    /// Leave the record waiting on the key its change still runs under, or end it
    /// on the final it already reached; answers the record's id.
    fn settle_operation(
        &self,
        provisional: &str,
        running: Option<String>,
        status: Option<&mut crate::wire::WireStatus>,
        settled: Option<&crate::wire::WireStatus>,
        Settle {
            may_rekey,
            stamp_key,
        }: Settle,
        now: Instant,
    ) -> String {
        if let Some(key) = running {
            let id = if may_rekey
                && crate::engine::status_op::is_minted_status_id(&key)
                && self.operations.rekey(provisional, &key)
            {
                key.clone()
            } else {
                self.operations.await_key(provisional, &key);
                provisional.to_string()
            };
            if let Some(settled) = settled {
                let (message, segments) = settled.for_record();
                self.operations.finish_by_key(
                    &key,
                    StatusTone::from_wire(&settled.tone),
                    &message,
                    segments.as_deref(),
                    now,
                );
            }
            id
        } else {
            match status {
                Some(status) => {
                    if stamp_key && status.key.is_none() {
                        status.key = Some(provisional.to_string());
                    }
                    let (message, segments) = status.for_record();
                    self.operations.finish(
                        provisional,
                        StatusTone::from_wire(&status.tone),
                        &message,
                        segments.as_deref(),
                        now,
                    );
                }
                None => self
                    .operations
                    .finish(provisional, StatusTone::Info, "", None, now),
            }
            provisional.to_string()
        }
    }

    /// Open a running record under `id`, with the policy `[server]` sets now, for
    /// a change dispatched outside [`Self::apply_wire_operation`].
    pub fn open_operation(&self, id: &str, kind: OperationKind) {
        self.operations.open(
            id,
            kind,
            OperationPolicy::from_server(&self.config.server),
            Instant::now(),
        );
    }

    /// Add facts to the record waiting on `key`, or, with no key, to the record
    /// being dispatched right now; a no-op when neither names a record.
    pub(crate) fn note_operation(&self, key: Option<&str>, notes: &OperationNotes) {
        if let Some(key) = key.or(self.operation_in_dispatch.as_deref()) {
            self.operations.note(key, notes);
        }
    }

    /// A launch reported back: finish the records waiting on `key`. A failed
    /// launch is partial, not failed, for a record whose created tab still exists.
    pub(crate) fn finish_launch_operations(
        &self,
        key: &str,
        tab_id: Option<&str>,
        ended: LaunchEnded,
        message: &str,
        segments: Option<&[ProseSegment]>,
    ) {
        let now = Instant::now();
        if ended == LaunchEnded::Launched {
            self.operations.finish_awaiting_as(
                key,
                OperationState::Succeeded,
                message,
                segments,
                now,
            );
            return;
        }
        if let Some(tab_id) = tab_id
            && self.owning_session_for_tab(tab_id).is_none()
        {
            self.operations.retract_created(key, tab_id);
        }
        self.operations
            .finish_by_key(key, StatusTone::Error, message, segments, now);
    }

    /// A config reload ended as `outcome` says: finish the records of every client
    /// that asked for it. Called once per reload by that serving mode's reload owner.
    pub fn finish_config_reload_operations(
        &self,
        outcome: &crate::config_reload_status::ConfigReloadOutcome,
    ) {
        let (state, message) = outcome.record();
        self.operations
            .finish_reload(state, &message, Instant::now());
    }

    /// Forget the finished records past their retention, so a registry nobody
    /// reads still lets go of them.
    pub(crate) fn prune_operations(&self) {
        self.operations.prune(Instant::now());
    }
}

/// Write `key` onto every status `reaction` carries with no key of its own, so a
/// client that asked under that operation id replaces its busy rather than
/// getting a second, unkeyed status beside it. A status that already names a key
/// keeps it, and a reaction with no status is left as it is.
fn stamp_status_key(reaction: &mut crate::engine::EventReaction, key: &str) {
    match reaction {
        crate::engine::EventReaction::Status(update) => {
            if update.key.is_none() {
                update.key = Some(key.to_string());
            }
        }
        crate::engine::EventReaction::Multi(items) => {
            for item in items {
                stamp_status_key(item, key);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: OperationPolicy = OperationPolicy {
        unknown_after: Duration::from_secs(60),
        retention: Duration::from_secs(120),
    };

    fn state_of(ops: &Operations, id: &str, now: Instant) -> OperationState {
        ops.view(id, now).expect("record present").state
    }

    /// A record's end and its closing clause are separated by exactly one full
    /// stop, whether or not the end already has one.
    #[test]
    fn closing_a_record_end_puts_one_full_stop_between_the_sentences() {
        let closing = " Already saved before that: the provider.";
        for (end, expected) in [
            (
                "Saved the startup command.",
                "Saved the startup command. Already saved before that: the provider.",
            ),
            (
                "Saved the startup command",
                "Saved the startup command. Already saved before that: the provider.",
            ),
        ] {
            let mut closed = End {
                state: OperationState::Succeeded,
                message: end.to_string(),
                segments: None,
                reason: None,
                at: Instant::now(),
            };
            close_end(&mut closed, None, closing);
            assert_eq!(closed.message, expected, "{end:?}");
        }
    }

    /// A reload that set a listener change going is not over until the change
    /// is: a failure of it makes the outcome partial and names it, whether it
    /// lands after the owner said the reload applied or before.
    #[test]
    fn a_reload_waits_for_the_listener_changes_it_set_off() {
        let t0 = Instant::now();
        let open = || {
            let ops = Operations::default();
            ops.open("r", OperationKind::ConfigReload, POLICY, t0);
            ops.await_reload("r", crate::engine::ReloadSlot::Now);
            ops.reload_closed();
            ops
        };

        // Still running after the owner's word, finished by the change's.
        let ops = open();
        ops.listener_change_started();
        ops.finish_reload(OperationState::Succeeded, "Reloaded.", t0);
        assert_eq!(state_of(&ops, "r", t0), OperationState::Running);
        ops.listener_change_done(None, t0);
        let done = ops.view("r", t0).unwrap();
        assert_eq!(done.state, OperationState::Succeeded);
        assert_eq!(done.message, "Reloaded.");

        // A failed change makes it partial and names the failure.
        let ops = open();
        ops.listener_change_started();
        ops.finish_reload(OperationState::Succeeded, "Reloaded.", t0);
        ops.listener_change_done(Some("the port is taken.".to_string()), t0);
        let done = ops.view("r", t0).unwrap();
        assert_eq!(done.state, OperationState::Partial);
        assert_eq!(
            done.message,
            "Reloaded. The listener changes this reload asked for did not all work: the port is taken."
        );

        // Answered before the owner spoke, and refused outright.
        let ops = open();
        ops.listener_change_started();
        ops.listener_change_done(Some("refused.".to_string()), t0);
        assert_eq!(state_of(&ops, "r", t0), OperationState::Running);
        ops.finish_reload(OperationState::Succeeded, "Reloaded.", t0);
        assert_eq!(state_of(&ops, "r", t0), OperationState::Partial);
        let ops = open();
        ops.listener_change_failed("not asked.".to_string());
        ops.finish_reload(OperationState::Succeeded, "Reloaded.", t0);
        assert_eq!(state_of(&ops, "r", t0), OperationState::Partial);

        // A reload that failed stays failed.
        let ops = open();
        ops.finish_reload(OperationState::Failed, "No.", t0);
        assert_eq!(state_of(&ops, "r", t0), OperationState::Failed);
    }

    /// A reload that could not start because the config writer was busy ends
    /// failed for something in the way, not for the file, and says so to a
    /// client; a reload that failed on the file carries no such reason.
    #[test]
    fn a_reload_that_could_not_start_ends_failed_for_something_in_the_way() {
        let t0 = Instant::now();
        let ops = Operations::default();
        ops.open("r", OperationKind::ConfigReload, POLICY, t0);
        ops.await_reload("r", crate::engine::ReloadSlot::Now);
        ops.fail_reload("Config writer is busy; please retry.", t0);
        let failed = ops.view("r", t0).unwrap();
        assert_eq!(failed.state, OperationState::Failed);
        assert_eq!(failed.reason, Some(crate::answer::Reason::InTheWay));
        assert_eq!(
            serde_json::to_value(&failed).unwrap()["reason"],
            "in-the-way"
        );

        let ops = Operations::default();
        ops.open("r", OperationKind::ConfigReload, POLICY, t0);
        ops.await_reload("r", crate::engine::ReloadSlot::Now);
        ops.reload_closed();
        ops.finish_reload(OperationState::Failed, "bad toml", t0);
        let failed = ops.view("r", t0).unwrap();
        assert_eq!(failed.reason, None);
        assert!(
            serde_json::to_value(&failed)
                .unwrap()
                .get("reason")
                .is_none()
        );
    }

    #[test]
    fn a_keyed_final_finishes_the_record_waiting_on_it_with_its_sentence() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);
        assert_eq!(state_of(&ops, "op-1", t0), OperationState::Running);

        let segments = vec![ProseSegment::Text("Deleted.".to_string())];
        ops.finish_by_key("op-1", StatusTone::Info, "Deleted.", Some(&segments), t0);

        let view = ops.view("op-1", t0).unwrap();
        assert_eq!(view.state, OperationState::Succeeded);
        assert_eq!(view.message, "Deleted.");
        assert_eq!(view.segments, Some(segments));
    }

    #[test]
    fn the_final_settles_the_state_with_the_notes() {
        let refused_branch = OperationPart {
            part: PartKind::Branch,
            subject: "feat".to_string(),
            outcome: PartOutcome::Refused,
            reason: Some("checked out elsewhere".to_string()),
        };
        let removed_worktree = OperationPart {
            part: PartKind::Worktree,
            subject: "/w".to_string(),
            outcome: PartOutcome::Removed,
            reason: None,
        };
        let cases: Vec<(&str, StatusTone, OperationNotes, OperationState)> = vec![
            (
                "an info with nothing missed",
                StatusTone::Info,
                OperationNotes::default(),
                OperationState::Succeeded,
            ),
            (
                "an error with nothing done",
                StatusTone::Error,
                OperationNotes::default(),
                OperationState::Failed,
            ),
            (
                "a warning with nothing done",
                StatusTone::Warning,
                OperationNotes::default(),
                OperationState::Failed,
            ),
            (
                "a warning after something was created",
                StatusTone::Warning,
                OperationNotes {
                    created: vec!["s1".to_string()],
                    ..Default::default()
                },
                OperationState::Partial,
            ),
            (
                "an error after something was removed",
                StatusTone::Error,
                OperationNotes {
                    removed: vec!["s1".to_string()],
                    ..Default::default()
                },
                OperationState::Partial,
            ),
            (
                "a removed worktree beside a refused branch",
                StatusTone::Warning,
                OperationNotes {
                    parts: vec![removed_worktree, refused_branch.clone()],
                    ..Default::default()
                },
                OperationState::Partial,
            ),
            (
                "only a refused part",
                StatusTone::Info,
                OperationNotes {
                    parts: vec![refused_branch],
                    ..Default::default()
                },
                OperationState::Failed,
            ),
        ];
        for (name, tone, notes, expected) in cases {
            let ops = Operations::default();
            let t0 = Instant::now();
            ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);
            ops.note("op-1", &notes);
            ops.finish_by_key("op-1", tone, "x", None, t0);
            assert_eq!(state_of(&ops, "op-1", t0), expected, "{name}");
        }
    }

    #[test]
    fn a_record_past_its_unknown_threshold_reads_unknown_stays_open_and_finishes_with_the_real_outcome()
     {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);

        let late = t0 + Duration::from_secs(61);
        assert_eq!(state_of(&ops, "op-1", late), OperationState::Unknown);
        // Far past the threshold AND the retention: an open record is kept.
        let much_later = t0 + Duration::from_secs(10_000);
        assert_eq!(state_of(&ops, "op-1", much_later), OperationState::Unknown);

        ops.finish_by_key("op-1", StatusTone::Error, "git refused", None, much_later);
        let view = ops.view("op-1", much_later).unwrap();
        assert_eq!(view.state, OperationState::Failed);
        assert_eq!(view.message, "git refused");
    }

    #[test]
    fn a_finished_record_is_kept_for_its_retention_and_then_forgotten() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::TabClose, POLICY, t0);
        ops.finish("op-1", StatusTone::Info, "Closed.", None, t0);

        assert!(ops.view("op-1", t0 + Duration::from_secs(119)).is_some());
        assert!(ops.view("op-1", t0 + Duration::from_secs(120)).is_none());
    }

    /// A record somebody keeps until a moment outlives its retention until
    /// then, and is forgotten after it like any other.
    #[test]
    fn a_kept_record_outlives_its_retention_until_the_moment_it_is_kept_for() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentCreate, POLICY, t0);
        ops.keep_until("op-1", t0 + Duration::from_secs(600));
        ops.finish("op-1", StatusTone::Info, "Created.", None, t0);

        assert!(ops.view("op-1", t0 + Duration::from_secs(599)).is_some());
        assert!(ops.view("op-1", t0 + Duration::from_secs(600)).is_none());
    }

    #[test]
    fn a_final_under_another_key_leaves_the_record_running() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);
        ops.finish_by_key("op-2", StatusTone::Info, "other", None, t0);
        assert_eq!(state_of(&ops, "op-1", t0), OperationState::Running);
    }

    #[test]
    fn a_hand_off_moves_the_wait_to_the_operation_that_carries_the_outcome() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-lookup", OperationKind::AgentCreate, POLICY, t0);
        ops.hand_off("op-lookup", "op-create");

        // The lookup's own key is cleared on a hand-off; that is not the end.
        ops.finish_by_key("op-lookup", StatusTone::Info, "", None, t0);
        assert_eq!(state_of(&ops, "op-lookup", t0), OperationState::Running);

        ops.note(
            "op-create",
            &OperationNotes {
                created: vec!["s9".to_string()],
                ..Default::default()
            },
        );
        ops.finish_by_key("op-create", StatusTone::Info, "Created.", None, t0);
        let view = ops.view("op-lookup", t0).unwrap();
        assert_eq!(view.state, OperationState::Succeeded);
        assert_eq!(view.created, vec!["s9".to_string()]);
    }

    #[test]
    fn a_record_rekeyed_before_anybody_knew_its_id_waits_on_the_new_one() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-tmp", OperationKind::AgentDelete, POLICY, t0);
        ops.note(
            "op-tmp",
            &OperationNotes {
                removed: vec!["s1".to_string()],
                ..Default::default()
            },
        );
        ops.rekey("op-tmp", "op-7");

        assert!(ops.view("op-tmp", t0).is_none());
        ops.finish_by_key("op-7", StatusTone::Info, "Deleted.", None, t0);
        let view = ops.view("op-7", t0).unwrap();
        assert_eq!(view.state, OperationState::Succeeded);
        assert_eq!(view.removed, vec!["s1".to_string()]);
    }

    #[test]
    fn records_waiting_on_one_shared_key_all_finish_with_its_final() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentStop, POLICY, t0);
        ops.open("op-2", OperationKind::AgentStop, POLICY, t0);
        ops.await_key("op-1", "detach-agent:s1");
        ops.await_key("op-2", "detach-agent:s1");

        ops.finish_by_key("detach-agent:s1", StatusTone::Info, "Stopped.", None, t0);
        assert_eq!(ops.view("op-1", t0).unwrap().message, "Stopped.");
        assert_eq!(ops.view("op-2", t0).unwrap().message, "Stopped.");
    }

    #[test]
    fn an_explicit_completion_overrides_what_the_tone_would_say() {
        let ops = Operations::default();
        let t0 = Instant::now();
        let key = launch_binding_key("t1");
        ops.open("op-1", OperationKind::TabCreate, POLICY, t0);
        ops.note(
            "op-1",
            &OperationNotes {
                created: vec!["t1".to_string()],
                ..Default::default()
            },
        );
        ops.await_key("op-1", &key);

        ops.finish_awaiting_as(&key, OperationState::Failed, "Tab launch failed", None, t0);
        assert_eq!(state_of(&ops, "op-1", t0), OperationState::Failed);
    }

    #[test]
    fn a_held_key_refuses_only_the_changes_it_conflicts_with() {
        use crate::engine::InFlightKey;
        let agent = |id: &str| InFlightKey::Agent(id.to_string());
        let project = |id: &str| InFlightKey::Project(id.to_string());
        let cases: Vec<(&str, Hold, Hold, bool)> = vec![
            (
                "the same agent, both exclusive",
                Hold::exclusive(agent("s1")),
                Hold::exclusive(agent("s1")),
                true,
            ),
            (
                "a change inside an agent another change holds",
                Hold::exclusive(agent("s1")),
                Hold::shared(agent("s1")),
                true,
            ),
            (
                "another agent",
                Hold::exclusive(agent("s1")),
                Hold::exclusive(agent("s2")),
                false,
            ),
            (
                "two creates in one project",
                Hold::shared(project("p1")),
                Hold::shared(project("p1")),
                false,
            ),
            (
                "a project removal while a create holds the project",
                Hold::shared(project("p1")),
                Hold::exclusive(project("p1")),
                true,
            ),
            (
                "the macro list",
                Hold::exclusive(InFlightKey::MacroList),
                Hold::exclusive(InFlightKey::MacroList),
                true,
            ),
            (
                "the macro list beside the environment",
                Hold::exclusive(InFlightKey::MacroList),
                Hold::exclusive(InFlightKey::GlobalEnv),
                false,
            ),
        ];
        for (name, held, wanted, refused) in cases {
            let ops = Operations::default();
            let t0 = Instant::now();
            ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);
            ops.admit(Some("op-1"), &[], std::slice::from_ref(&held))
                .expect("nothing else is running");
            let answer = ops.admit(None, std::slice::from_ref(&wanted), &[]);
            assert_eq!(answer.is_err(), refused, "{name}");
        }
    }

    #[test]
    fn the_create_guard_names_the_record_that_owns_it_not_the_oldest_create() {
        let ops = Operations::default();
        let t0 = Instant::now();
        assert_eq!(ops.create_guard_record(), None);
        // An older create-kind record that does not own the guard.
        ops.open("op-older", OperationKind::AgentCreate, POLICY, t0);
        ops.open(
            "op-lookup",
            OperationKind::AgentCreate,
            POLICY,
            t0 + std::time::Duration::from_secs(1),
        );
        ops.hand_off("op-lookup", "op-create");
        ops.set_create_guard("op-create");
        // The record waiting on the guard's operation is the one named.
        assert_eq!(ops.create_guard_record().as_deref(), Some("op-lookup"));

        // An operation no record follows names nothing.
        ops.set_create_guard("op-tui");
        assert_eq!(ops.create_guard_record(), None);

        ops.set_create_guard("op-create");
        ops.clear_create_guard();
        assert_eq!(ops.create_guard_record(), None);
    }

    #[test]
    fn a_refusal_names_the_operation_in_the_way_until_it_finishes() {
        use crate::engine::InFlightKey;
        let ops = Operations::default();
        let t0 = Instant::now();
        let key = InFlightKey::Agent("s1".to_string());
        ops.open("op-7", OperationKind::AgentDelete, POLICY, t0);
        ops.admit(Some("op-7"), &[], &[Hold::exclusive(key.clone())])
            .unwrap();

        // A second change wanting the agent, from a record of its own.
        ops.open("op-8", OperationKind::AgentStop, POLICY, t0);
        let refusal = ops
            .admit(Some("op-8"), &[Hold::exclusive(key.clone())], &[])
            .expect_err("the delete holds the agent");
        assert_eq!(refusal.id, "op-7");
        let sentence = refusal.to_string();
        assert!(sentence.contains("op-7"), "{sentence}");
        assert!(sentence.contains("deleting an agent"), "{sentence}");

        ops.finish("op-7", StatusTone::Info, "Deleted.", None, t0);
        assert!(
            ops.admit(None, &[Hold::exclusive(key)], &[]).is_ok(),
            "a finished record holds nothing"
        );
    }

    #[test]
    fn a_hold_given_by_key_reaches_the_record_waiting_on_it() {
        use crate::engine::InFlightKey;
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-lookup", OperationKind::AgentCreate, POLICY, t0);
        ops.hand_off("op-lookup", "op-create");

        ops.hold(
            "op-create",
            &Hold::exclusive(InFlightKey::Agent("s9".to_string())),
        );

        let refusal = ops
            .admit(
                None,
                &[Hold::exclusive(InFlightKey::Agent("s9".to_string()))],
                &[],
            )
            .expect_err("the create holds the agent it made");
        assert_eq!(refusal.id, "op-lookup");
    }

    #[test]
    fn a_record_finishes_once() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::TabClose, POLICY, t0);
        ops.finish("op-1", StatusTone::Info, "first", None, t0);
        ops.finish("op-1", StatusTone::Error, "second", None, t0);
        ops.finish_by_key("op-1", StatusTone::Error, "third", None, t0);
        let view = ops.view("op-1", t0).unwrap();
        assert_eq!(view.state, OperationState::Succeeded);
        assert_eq!(view.message, "first");
    }

    mod dispatch {
        use super::*;
        use crate::engine::test_support::{sample_project, sample_session, test_engine};
        use crate::wire::WireCommand;

        fn engine_with_session() -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
            let (mut engine, tmp) = test_engine();
            engine.projects.push(sample_project("p1", "/tmp/p1"));
            let session = sample_session("s1", "p1", "feat");
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
            (engine, tmp)
        }

        #[test]
        fn a_change_that_finishes_inside_the_call_ends_its_record_on_the_final_it_answered_with() {
            let (mut engine, _tmp) = engine_with_session();

            let outcome = engine
                .apply_wire_operation(
                    WireCommand::DeleteSession {
                        branches: None,
                        session_id: "s1".to_string(),
                        delete_worktree: false,
                        delete_branch: None,
                        delete_folder: None,
                    },
                    OperationKind::AgentDelete,
                )
                .expect("the delete dispatches");

            let id = outcome.operation_id.clone().expect("an operation id");
            let status = outcome.status.expect("the delete's final");
            assert_eq!(
                status.key.as_deref(),
                Some(id.as_str()),
                "the final carries the id"
            );
            let view = engine
                .operations
                .view(&id, Instant::now())
                .expect("a record");
            assert_eq!(view.kind, OperationKind::AgentDelete);
            assert_eq!(view.state, OperationState::Succeeded);
            assert_eq!(view.message, status.message);
            assert_eq!(view.removed, vec!["s1".to_string()]);
            assert_eq!(
                view.parts,
                vec![
                    OperationPart {
                        part: PartKind::Worktree,
                        subject: "/tmp/s1-worktree".to_string(),
                        outcome: PartOutcome::Kept,
                        reason: None,
                    },
                    OperationPart {
                        part: PartKind::Branch,
                        subject: "feat".to_string(),
                        outcome: PartOutcome::Kept,
                        reason: None,
                    },
                ]
            );

            // Removing the project while keeping worktrees names each agent's
            // worktree as kept.
            let session = sample_session("s2", "p1", "other");
            engine.session_store.upsert_session(&session).unwrap();
            engine.sessions.push(session);
            let outcome = engine
                .apply_wire_operation(
                    WireCommand::RemoveProject {
                        project_id: "p1".to_string(),
                    },
                    OperationKind::ProjectRemove,
                )
                .expect("the removal dispatches");
            let view = engine
                .operations
                .view(&outcome.operation_id.unwrap(), Instant::now())
                .unwrap();
            assert_eq!(view.state, OperationState::Succeeded);
            assert_eq!(
                view.parts,
                vec![OperationPart {
                    part: PartKind::Worktree,
                    subject: "/tmp/s2-worktree".to_string(),
                    outcome: PartOutcome::Kept,
                    reason: None,
                }]
            );
        }

        #[test]
        fn the_engine_forgets_finished_records_on_its_periodic_pass() {
            let (mut engine, _tmp) = engine_with_session();
            let long_ago = Instant::now()
                .checked_sub(Duration::from_secs(10))
                .expect("the clock reaches back ten seconds");
            engine
                .operations
                .open("op-old", OperationKind::TabClose, POLICY_1S, long_ago);
            engine
                .operations
                .finish("op-old", StatusTone::Info, "", None, long_ago);
            assert_eq!(engine.operations.len(), 1);

            engine.poll_pty_activity();

            assert_eq!(
                engine.operations.len(),
                0,
                "a finished record past its retention goes"
            );
        }

        const POLICY_1S: OperationPolicy = OperationPolicy {
            unknown_after: Duration::from_secs(60),
            retention: Duration::from_secs(1),
        };

        #[test]
        fn a_change_refused_outright_leaves_no_record() {
            let (mut engine, _tmp) = engine_with_session();
            let error = engine
                .apply_wire_operation(
                    WireCommand::DetachAgent {
                        session_id: "ghost".to_string(),
                        force: false,
                    },
                    OperationKind::AgentStop,
                )
                .expect_err("an unknown agent is refused");
            assert!(error.to_string().contains("unknown session"), "{error}");
            assert!(
                format!("{:?}", engine.operations).contains("Operations(0)"),
                "no record is left behind: {:?}",
                engine.operations
            );
        }

        #[test]
        fn a_worker_run_delete_is_followed_under_its_own_key_and_learns_what_the_removal_left() {
            let (mut engine, _tmp) = engine_with_session();

            let outcome = engine
                .apply_wire_operation(
                    WireCommand::DeleteSession {
                        branches: None,
                        session_id: "s1".to_string(),
                        delete_worktree: true,
                        delete_branch: Some(true),
                        delete_folder: None,
                    },
                    OperationKind::AgentDelete,
                )
                .expect("the delete dispatches");

            let busy = outcome.status.expect("the delete's busy");
            assert_eq!(busy.tone, "busy");
            let id = outcome.operation_id.expect("an operation id");
            assert_eq!(
                busy.key.as_deref(),
                Some(id.as_str()),
                "named after the delete's op"
            );
            // The delete looks for a mount first; the client follows it on to
            // the delete's own operation once that starts.
            let looked = crate::engine::test_support::finish_mount_check(&mut engine);
            let started = engine.drive_delete_followup(&looked);
            let delete_key = started
                .iter()
                .find_map(|status| status.key.clone())
                .expect("the delete's own keyed busy");
            let running = engine.operations.view(&id, Instant::now()).unwrap();
            assert_eq!(running.state, OperationState::Running);
            assert_eq!(running.removed, vec!["s1".to_string()]);
            // Gone from the agents once the look ends, and listed as being
            // removed for as long as the record runs.
            assert!(engine.sessions.iter().all(|s| s.id != "s1"));
            let removing: Vec<String> = engine
                .operations
                .removing_agents()
                .into_iter()
                .map(|view| view.id)
                .collect();
            assert_eq!(removing, vec!["s1".to_string()]);

            let _ =
                engine.drive_delete_followup(&crate::engine::EventReaction::WorktreeRemoveFailed {
                    session_id: "s1".to_string(),
                    message: "not a working tree".into(),
                });
            let view = engine.operations.view(&id, Instant::now()).unwrap();
            assert_eq!(
                view.parts,
                vec![
                    OperationPart {
                        part: PartKind::Worktree,
                        subject: "/tmp/s1-worktree".to_string(),
                        outcome: PartOutcome::Failed,
                        reason: Some("not a working tree".to_string()),
                    },
                    OperationPart {
                        part: PartKind::Branch,
                        subject: "feat".to_string(),
                        outcome: PartOutcome::Kept,
                        reason: None,
                    },
                ]
            );

            engine.operations.finish_by_key(
                &delete_key,
                StatusTone::Error,
                "not a working tree",
                None,
                Instant::now(),
            );
            assert!(
                engine.operations.removing_agents().is_empty(),
                "a finished delete is no longer removing anything"
            );
        }
    }

    /// Every branch an agent's delete reported is its own part, and a kept
    /// one carries why, which the command line prints beside it.
    #[test]
    fn agent_delete_parts_carry_why_each_branch_was_kept() {
        use crate::branch_history::{BranchFate, BranchOutcome, BranchRole, KeptBecause};
        use crate::engine::{RemovedBranches, WorktreeRemoval};
        let outcome = |name: &str, fate| BranchOutcome {
            role: BranchRole::Other,
            name: name.to_string(),
            fate,
        };
        let removal = WorktreeRemoval::Performed {
            branches: RemovedBranches::Outcomes(vec![
                outcome("feat", BranchFate::Deleted),
                outcome("spike", BranchFate::Kept(KeptBecause::NotOffered)),
                outcome("wip", BranchFate::Moved),
            ]),
        };
        let reasons: Vec<(String, PartOutcome, Option<String>)> =
            agent_delete_parts("/w", "feat", "feat", &removal)
                .into_iter()
                .skip(1)
                .map(|part| (part.subject, part.outcome, part.reason))
                .collect();
        assert_eq!(
            reasons,
            vec![
                ("feat".to_string(), PartOutcome::Deleted, None),
                (
                    "spike".to_string(),
                    PartOutcome::Kept,
                    Some("the dialog did not offer it".to_string())
                ),
                (
                    "wip".to_string(),
                    PartOutcome::Kept,
                    Some("it moved after the dialog read it".to_string())
                ),
            ]
        );
    }

    #[test]
    fn agent_delete_parts_name_each_branch_and_what_git_did() {
        use crate::engine::{RemovedBranches, WorktreeRemoval};
        use crate::git::{BranchDeletion, RemoveResult};
        let removed = |branch, initial| WorktreeRemoval::Performed {
            branches: RemovedBranches::Deleted(RemoveResult {
                branch,
                initial_branch: initial,
            }),
        };
        let part = |part, subject: &str, outcome, reason: Option<&str>| OperationPart {
            part,
            subject: subject.to_string(),
            outcome,
            reason: reason.map(str::to_string),
        };
        let cases = vec![
            (
                "the branch deleted",
                removed(BranchDeletion::Deleted, None),
                vec![
                    part(PartKind::Worktree, "/w", PartOutcome::Removed, None),
                    part(PartKind::Branch, "feat", PartOutcome::Deleted, None),
                ],
            ),
            (
                "the branch refused and the drifted birth branch already gone",
                removed(
                    BranchDeletion::Refused {
                        reason: "checked out".to_string(),
                    },
                    Some(BranchDeletion::AlreadyGone),
                ),
                vec![
                    part(PartKind::Worktree, "/w", PartOutcome::Removed, None),
                    part(
                        PartKind::Branch,
                        "feat",
                        PartOutcome::Refused,
                        Some("checked out"),
                    ),
                    part(PartKind::Branch, "born", PartOutcome::AlreadyGone, None),
                ],
            ),
            (
                "the branch kept because it was not dux's",
                WorktreeRemoval::Performed {
                    branches: RemovedBranches::Kept(crate::model::BranchKeptReason::UserDeclined),
                },
                vec![
                    part(PartKind::Worktree, "/w", PartOutcome::Removed, None),
                    part(PartKind::Branch, "feat", PartOutcome::Kept, None),
                ],
            ),
            (
                "a standalone agent's folder",
                WorktreeRemoval::NothingToRemove {
                    folder_label: "~/f".to_string(),
                    folder: crate::engine::FolderFate::KeptChosen,
                },
                vec![],
            ),
        ];
        for (name, removal, expected) in cases {
            assert_eq!(
                agent_delete_parts("/w", "feat", "born", &removal),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn a_record_serializes_in_the_documented_shape() {
        let ops = Operations::default();
        let t0 = Instant::now();
        ops.open("op-1", OperationKind::AgentDelete, POLICY, t0);
        ops.note(
            "op-1",
            &OperationNotes {
                removed: vec!["s1".to_string()],
                parts: vec![OperationPart {
                    part: PartKind::Branch,
                    subject: "feat".to_string(),
                    outcome: PartOutcome::AlreadyGone,
                    reason: None,
                }],
                ..Default::default()
            },
        );
        let json = serde_json::to_value(ops.view("op-1", t0).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "id": "op-1",
                "kind": "agent.delete",
                "state": "running",
                "message": "",
                "created": [],
                "removed": ["s1"],
                "parts": [{"part": "branch", "subject": "feat", "outcome": "already_gone"}],
            })
        );
    }
}
