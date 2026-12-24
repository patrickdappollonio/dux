//! Terminals and agent tabs a person closed whose program has not exited yet.
//! Their process waits in `terminating_ptys`, carrying what a surface draws in
//! their place; the reaper is the one place a closing thing leaves.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use chrono::{DateTime, Utc};

use super::{Engine, StatusUpdate};
use crate::closing_prose::ClosingKind;
use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::model::{ProviderKind, TerminalOwner};
use crate::status_text::StatusText;
use crate::statusline::StatusScope;

/// A terminal a person closed, as a surface draws it until its shell exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingTerminal {
    /// Who the terminal belonged to.
    pub owner: TerminalOwner,
    /// Its label.
    pub label: String,
    /// Its manual position among terminals, as it was when it was closed.
    pub sort_order: u64,
    /// When it was spawned.
    pub created_at: DateTime<Utc>,
    /// When it last printed as it was closed, or when it was spawned when it
    /// never printed; the list sorts a closing row by it.
    pub updated_at: DateTime<Utc>,
    /// The program it was running in the foreground as it was closed, which
    /// the list's search still matches.
    pub foreground_cmd: Option<String>,
    /// Which person's close closed it, counting up; a whole row's close closes
    /// its open tabs under one.
    pub close_seq: u64,
}

/// What a terminal row whose every tab is closing is named and sorted by: what
/// it was named and sorted by just before its last open tabs closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClosingRowKeys<'a> {
    /// The label of the first of those tabs.
    pub name: &'a str,
    /// When the oldest of those tabs was spawned.
    pub created_at: DateTime<Utc>,
    /// When the latest of those tabs last printed.
    pub updated_at: DateTime<Utc>,
}

/// An agent's tab a person closed, as the agent's strip draws it until its
/// program exits. Its stored row is already gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingTab {
    /// The agent the tab belonged to.
    pub session_id: String,
    /// Its position in the strip, in the order `AgentTab::sort_order` sorts by.
    pub position: i64,
    /// The provider it was running.
    pub provider: ProviderKind,
    /// When it was created, in milliseconds since the epoch.
    pub created_ms: i64,
}

/// What a closing program was, for the surfaces that draw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosingShell {
    /// A terminal.
    Terminal(ClosingTerminal),
    /// An agent's tab.
    Tab(ClosingTab),
}

impl ClosingShell {
    /// The agent whose row the closing thing belongs to, `None` for a project
    /// or standalone terminal.
    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Terminal(terminal) => match &terminal.owner {
                TerminalOwner::Session(session_id) => Some(session_id),
                TerminalOwner::Project(_) | TerminalOwner::Standalone => None,
            },
            Self::Tab(tab) => Some(&tab.session_id),
        }
    }
}

/// One close a person asked for, waiting for every program it closed to exit;
/// its final is emitted by the reaper when the last of them is gone.
#[derive(Debug)]
pub struct PendingClose {
    /// The key its busy and its final share.
    pub key: String,
    /// The ids still to be reaped.
    pub(crate) pending_ids: HashSet<String>,
    pub(crate) closed: ClosedThing,
    /// The ids force-stopped at the end of the wait.
    pub(crate) forced_at_deadline: HashSet<String>,
    /// The ids force-stopped before their wait ended because a person asked:
    /// closing them again, deleting or force-stopping their agent, or quitting.
    pub(crate) forced_on_request: HashSet<String>,
    /// Set when another action already told the person how this close ended.
    pub(crate) outcome_said: Option<SaidBy>,
    /// The wait the close promised, for the forced sentence.
    pub grace_seconds: u64,
    /// Who the final is for, captured when the close came in.
    pub scope: StatusScope,
}

/// What a close closed, for its sentences.
#[derive(Debug)]
pub(crate) enum ClosedThing {
    Terminal {
        label: String,
    },
    TerminalRow {
        name: String,
        tabs: usize,
    },
    Tab {
        /// The agent the tab belonged to.
        session_id: String,
        /// The tab closed.
        tab_id: String,
        /// The tab's name, as [`Engine::tab_prose_label`] last gave it and its
        /// busy last said it.
        label: String,
        /// The provider it was running, when its agent was known.
        provider: Option<ProviderKind>,
        /// The tab that took the agent's first place at the close.
        promoted: Option<TabId>,
        /// The conversation the tab left in its CLI.
        conversation_left: Option<super::ConversationLeft>,
        /// What the close did to the tab's agent, said last while it still holds.
        after: super::ClosedTabEffect,
    },
}

/// Which action already told the person how a close ended. The close's final
/// still ends a record that follows it, with a sentence no surface shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaidBy {
    /// The agent's Force stop, which counts the close's program in its own
    /// sentence.
    ForceStop,
    /// The agent's delete.
    Delete,
}

/// The strip labels of every agent a pending tab close belongs to, by agent id.
pub(crate) type ClosingTabStrips = HashMap<String, Vec<(TabId, String)>>;

/// What a tab's final says beyond the force-stop, worked out when it is said.
#[derive(Default)]
struct TabWords {
    closed: StatusText,
    tail: StatusText,
}

/// Whether a person closed a terminal, or its owner's end took it along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosedBy {
    /// A person's close, numbered as [`Engine::next_close_seq`] numbers it.
    Person {
        close_seq: u64,
    },
    Owner,
}

/// What a close does to a target that is already closing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnClosing {
    /// Nothing: it goes on waiting for its program.
    Leave,
    /// Its program is force-stopped now.
    ForceStop,
}

impl From<bool> for OnClosing {
    /// A close's `force`, as the wire and the command line send it.
    fn from(force: bool) -> Self {
        if force { Self::ForceStop } else { Self::Leave }
    }
}

/// The keyed busy a close shows until the reaper says how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingBusy {
    /// The key the busy and its final share.
    pub key: String,
    /// The busy sentence.
    pub message: StatusText,
    /// Who the busy is for, the same audience as its final.
    pub scope: StatusScope,
}

impl ClosingBusy {
    /// The busy as a status.
    pub fn status(&self) -> StatusUpdate {
        StatusUpdate::busy(self.message.clone())
            .with_key(self.key.clone())
            .with_scope(self.scope.clone())
    }
}

/// The key a close of one terminal or one tab is followed under.
pub fn close_pty_status_key(id: &str) -> String {
    format!("close-pty:{id}")
}

/// The key a close of a whole terminal row is followed under.
pub fn close_terminal_row_status_key(row_id: &str) -> String {
    format!("close-terminal-row:{row_id}")
}

fn other_tabs(tabs: usize) -> Option<String> {
    match tabs.saturating_sub(1) {
        0 => None,
        1 => Some("its other tab".to_string()),
        more => Some(format!("its other {more} tabs")),
    }
}

/// `first` followed by `rest`, keeping what `first` offers the surface, such as
/// the command that opens a closed tab's conversation.
pub(crate) fn followed_by(
    first: &StatusText,
    rest: impl IntoIterator<Item = StatusText>,
) -> StatusText {
    let mut text = first.clone();
    for part in rest {
        text.push(part);
    }
    text
}

fn terminal_forced_text(label: &str, grace_seconds: u64) -> StatusText {
    crate::status_text![
        n(label),
        format!(
            " did not exit within {grace_seconds} seconds, so dux force-stopped it. Anything \
             that was running in it is gone."
        )
    ]
}

/// Where a closed tab's first place is as its close is confirmed.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FirstPlace<'a> {
    /// The closed tab was not its agent's first.
    NotFirst,
    /// It was, and the tab that took its place holds it, named so.
    TakenBy(&'a str),
    /// It was, and the tab that took its place is gone too; the tab that holds
    /// the place now, when one does.
    LeftAgain(Option<&'a str>),
    /// It was, and where the place went is not known: its agent is gone.
    Unknown,
}

/// What a closed tab was as it left, which names it when its own name cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosedTabWas {
    /// Closing, waiting for its program to exit.
    Closing,
    /// Running nothing.
    Stopped,
}

/// Agent `session_id`'s strip in `strips`, empty when it has none there.
fn strip_of<'a>(strips: &'a ClosingTabStrips, session_id: &str) -> &'a [(TabId, String)] {
    strips.get(session_id).map_or(&[], Vec::as_slice)
}

impl From<bool> for ClosedTabWas {
    /// What a tab that was running, or not, is as its close takes it off.
    fn from(running: bool) -> Self {
        if running {
            Self::Closing
        } else {
            Self::Stopped
        }
    }
}

/// The name tab `id` has on `strip`, as prose names it.
pub(crate) fn tab_name_on(strip: &[(TabId, String)], id: &str) -> Option<String> {
    strip
        .iter()
        .find(|(tab, _)| tab.as_str() == id)
        .map(|(_, label)| crate::agent_tabs::prose_tab_label(label))
}

/// `name`, unless a tab of `strip` other than `closed` holds it.
pub(crate) fn unheld<'a>(
    name: Option<&'a str>,
    strip: &[(TabId, String)],
    closed: &str,
) -> Option<&'a str> {
    name.filter(|name| {
        !strip.iter().any(|(tab, label)| {
            tab.as_str() != closed && crate::agent_tabs::prose_tab_label(label) == *name
        })
    })
}

/// The sentence that confirms a tab's close: by its `name`, else by its
/// `provider` and what it `was`, or by its first place, and where that place
/// went.
pub(crate) fn closed_tab_sentence(
    name: Option<&str>,
    provider: Option<&str>,
    was: ClosedTabWas,
    first: FirstPlace<'_>,
) -> StatusText {
    let mut sentence = match (first, name) {
        (FirstPlace::NotFirst | FirstPlace::Unknown, Some(name)) => {
            crate::status_text!["Closed the ", n(name), " tab."]
        }
        (FirstPlace::NotFirst | FirstPlace::Unknown, None) => match (was, provider) {
            (ClosedTabWas::Closing, Some(provider)) => {
                crate::status_text!["Closed the ", n(provider), " tab that was closing."]
            }
            (ClosedTabWas::Closing, None) => StatusText::from("Closed the tab that was closing."),
            (ClosedTabWas::Stopped, Some(provider)) => {
                crate::status_text!["Closed the stopped ", n(provider), " tab."]
            }
            (ClosedTabWas::Stopped, None) => StatusText::from("Closed the stopped tab."),
        },
        (FirstPlace::TakenBy(_) | FirstPlace::LeftAgain(_), Some(name)) => {
            crate::status_text!["Closed the first tab, ", n(name), "."]
        }
        (FirstPlace::TakenBy(_) | FirstPlace::LeftAgain(_), None) => {
            StatusText::from("Closed the agent's first tab.")
        }
    };
    match first {
        FirstPlace::NotFirst | FirstPlace::Unknown => {}
        FirstPlace::TakenBy(successor) => sentence.push(crate::status_text![
            " ",
            n(successor),
            " took its place as the agent's first tab."
        ]),
        FirstPlace::LeftAgain(Some(holder)) => sentence.push(crate::status_text![
            " The tab that took its place has closed too, and ",
            n(holder),
            " is the agent's first tab now."
        ]),
        FirstPlace::LeftAgain(None) => {
            sentence.push(" The tab that took its place has closed too.");
        }
    }
    sentence
}

impl ClosedThing {
    /// What a close of the closing `shell` alone, `id` named `label`, closed.
    fn of(shell: &ClosingShell, id: &str, label: String) -> Self {
        match shell {
            ClosingShell::Terminal(_) => Self::Terminal { label },
            ClosingShell::Tab(tab) => Self::Tab {
                session_id: tab.session_id.clone(),
                tab_id: id.to_string(),
                label,
                provider: Some(tab.provider.clone()),
                promoted: None,
                conversation_left: None,
                after: super::ClosedTabEffect::Nothing,
            },
        }
    }

    /// The sentence that confirms a tab's close, naming it as `as_left` read
    /// unless a tab on the strip `once_gone` reads holds that name now, and the
    /// tab in its first place as `once_gone` reads; empty for a terminal.
    fn closed_tab_sentence(
        &self,
        engine: &Engine,
        as_left: &ClosingTabStrips,
        once_gone: &ClosingTabStrips,
    ) -> StatusText {
        let Self::Tab {
            session_id,
            tab_id,
            label,
            provider,
            promoted,
            conversation_left,
            ..
        } = self
        else {
            return StatusText::default();
        };
        let now = strip_of(once_gone, session_id);
        let closed =
            tab_name_on(strip_of(as_left, session_id), tab_id).unwrap_or_else(|| label.clone());
        let successor = promoted
            .as_ref()
            .and_then(|id| tab_name_on(now, id.as_str()));
        let holder = match (promoted, &successor) {
            (Some(_), None) if engine.session_by_id(session_id).is_some() => Some(tab_name_on(
                now,
                engine
                    .slot_tab_id_of(SessionIdRef::new(session_id))
                    .as_str(),
            )),
            _ => None,
        };
        let first = match (promoted, &successor, &holder) {
            (None, _, _) => FirstPlace::NotFirst,
            (Some(_), Some(successor), _) => FirstPlace::TakenBy(successor),
            (Some(_), None, Some(holder)) => FirstPlace::LeftAgain(holder.as_deref()),
            (Some(_), None, None) => FirstPlace::Unknown,
        };
        let sentence = closed_tab_sentence(
            unheld(Some(&closed), now, tab_id),
            provider
                .as_ref()
                .map(|provider| crate::agent_tabs::prose_tab_label(provider.as_str()))
                .as_deref(),
            ClosedTabWas::Closing,
            first,
        );
        match conversation_left {
            Some(left) => left.after(sentence),
            None => sentence,
        }
    }

    /// What a close's final says when `said_by` force-stopped it with its agent.
    fn went_with_agent(&self, said_by: SaidBy) -> StatusText {
        let agent = match said_by {
            SaidBy::Delete => "The agent was deleted, and ",
            SaidBy::ForceStop => "The agent was force-stopped, and ",
        };
        match self {
            Self::Terminal { label } => {
                crate::status_text![agent, n(label), ", which was closing, went with it."]
            }
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text![agent, n(name), ", which was closing, went with it."],
                Some(others) => crate::status_text![
                    agent,
                    n(name),
                    format!(" and {others}, which were closing, went with it.")
                ],
            },
            Self::Tab { label, .. } => {
                crate::status_text![agent, "its closing ", n(label), " tab went with it."]
            }
        }
    }

    fn busy(&self) -> StatusText {
        match self {
            Self::Terminal { label } => crate::status_text!["Closing ", n(label), "…"],
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text!["Closing ", n(name), "…"],
                Some(others) => {
                    crate::status_text!["Closing ", n(name), format!(" and {others}…")]
                }
            },
            Self::Tab { label, .. } => crate::status_text!["Closing the ", n(label), " tab…"],
        }
    }

    /// The busy of a force-stop of `forcing` of this close's programs.
    fn force_busy(&self, forcing: usize) -> StatusText {
        match self {
            Self::Terminal { label } => crate::status_text!["Force-stopping ", n(label), "…"],
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text!["Force-stopping ", n(name), "…"],
                Some(others) if forcing < *tabs => crate::status_text![
                    format!("Force-stopping {forcing} of the shells of "),
                    n(name),
                    format!(" and {others}…")
                ],
                Some(others) => {
                    crate::status_text!["Force-stopping ", n(name), format!(" and {others}…")]
                }
            },
            Self::Tab { label, .. } => {
                crate::status_text!["Force-stopping the program of the ", n(label), " tab…"]
            }
        }
    }

    fn clean_final(&self, tab: TabWords) -> super::Final {
        super::Final::info(match self {
            Self::Terminal { label } => super::closed_terminal_notice(label),
            Self::TerminalRow { name, tabs } => super::closed_terminal_row_notice(name, *tabs),
            Self::Tab { .. } => followed_by(&tab.closed, [tab.tail]),
        })
    }

    /// The final when `forced` of this close's programs did not exit within
    /// the wait. Info like the others: the person asked for a close and got
    /// one, and the sentence says what the force-stop took.
    fn forced_final(&self, grace_seconds: u64, forced: usize, tab: TabWords) -> super::Final {
        super::Final::info(match self {
            Self::Terminal { label } => terminal_forced_text(label, grace_seconds),
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => terminal_forced_text(name, grace_seconds),
                Some(others) if forced < *tabs => crate::status_text![
                    "Closed ",
                    n(name),
                    format!(
                        " and {others}. {forced} of their shells did not exit within \
                         {grace_seconds} seconds, so dux force-stopped {}. Anything that was \
                         running in them is gone.",
                        if forced == 1 { "it" } else { "them" }
                    )
                ],
                Some(others) => crate::status_text![
                    n(name),
                    format!(
                        " and {others} did not all exit within {grace_seconds} seconds, so dux \
                         force-stopped them. Anything that was running in them is gone."
                    )
                ],
            },
            Self::Tab { .. } => followed_by(
                &tab.closed,
                [
                    format!(
                        " Its program did not exit within {grace_seconds} seconds, so dux \
                         force-stopped it. Anything that was running in the tab is gone."
                    )
                    .into(),
                    tab.tail,
                ],
            ),
        })
    }

    /// The final when `forced` of this close's programs were force-stopped and
    /// a person asked for at least one of them; info, since that is what they
    /// asked for.
    fn forced_on_request_final(&self, forced: usize, tab: TabWords) -> super::Final {
        super::Final::info(match self {
            Self::Terminal { label } => crate::status_text![
                "Force-stopped ",
                n(label),
                ". Anything that was running in it is gone."
            ],
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text![
                    "Force-stopped ",
                    n(name),
                    ". Anything that was running in it is gone."
                ],
                Some(others) if forced < *tabs => crate::status_text![
                    "Closed ",
                    n(name),
                    format!(
                        " and {others}, and dux force-stopped {forced} of their shells. \
                         Anything that was running in them is gone."
                    )
                ],
                Some(others) => crate::status_text![
                    "Force-stopped ",
                    n(name),
                    format!(" and {others}. Anything that was running in them is gone.")
                ],
            },
            Self::Tab { .. } => followed_by(
                &tab.closed,
                [
                    " dux force-stopped its program. Anything that was running in the tab is gone."
                        .into(),
                    tab.tail,
                ],
            ),
        })
    }
}

impl PendingClose {
    /// Whether a person asked to force-stop any of this close's programs.
    pub fn is_forced(&self) -> bool {
        !self.forced_on_request.is_empty()
    }

    /// This close's busy, naming its tab as `strips` does, when they name it
    /// otherwise than the busy last did; `None` for a terminal's close.
    fn renamed_busy(&mut self, strips: &ClosingTabStrips) -> Option<StatusUpdate> {
        let ClosedThing::Tab {
            session_id,
            tab_id,
            label,
            ..
        } = &mut self.closed
        else {
            return None;
        };
        let now = tab_name_on(strips.get(session_id.as_str())?, tab_id)?;
        if now == *label {
            return None;
        }
        *label = now;
        let busy = if self.forced_on_request.is_empty() {
            self.closed.busy()
        } else {
            self.closed.force_busy(self.forced_on_request.len())
        };
        Some(
            StatusUpdate::busy(busy)
                .with_key(self.key.clone())
                .with_scope(self.scope.clone()),
        )
    }

    /// The final the reaper emits once the last program of this close is gone,
    /// naming the closed tab as `as_left` read and the tab that took its
    /// first place as `once_gone` read, and saying what the close did to its
    /// agent as `engine` says it is now.
    pub(crate) fn resolved(
        &self,
        engine: &Engine,
        as_left: &ClosingTabStrips,
        once_gone: &ClosingTabStrips,
    ) -> super::ResolvedFinal {
        if let Some(said_by) = self.outcome_said {
            let said = super::Final::info(self.closed.went_with_agent(said_by))
                .quiet_on(crate::statusline::QuietSurfaces::BOTH);
            return super::ResolvedFinal::new(self.key.clone(), said)
                .with_scope(self.scope.clone());
        }
        let tab = match &self.closed {
            ClosedThing::Tab {
                session_id, after, ..
            } => TabWords {
                closed: self.closed.closed_tab_sentence(engine, as_left, once_gone),
                tail: engine.closed_tab_tail(session_id, *after),
            },
            ClosedThing::Terminal { .. } | ClosedThing::TerminalRow { .. } => TabWords::default(),
        };
        let forced = self
            .forced_on_request
            .union(&self.forced_at_deadline)
            .count();
        let outcome = if !self.forced_on_request.is_empty() {
            self.closed.forced_on_request_final(forced, tab)
        } else if forced > 0 {
            self.closed.forced_final(self.grace_seconds, forced, tab)
        } else {
            self.closed.clean_final(tab)
        };
        super::ResolvedFinal::new(self.key.clone(), outcome).with_scope(self.scope.clone())
    }
}

/// How many programs a person closed are still running, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClosingLeft {
    /// Terminals.
    pub terminals: usize,
    /// Agents' tabs.
    pub tabs: usize,
}

impl ClosingLeft {
    /// Whether nothing a person closed is still running.
    pub fn is_empty(&self) -> bool {
        self.terminals + self.tabs == 0
    }
}

/// The line a quit says when it waits for nothing but programs a person
/// closed, so the wait is never silent.
pub fn format_closing_wait_start(left: ClosingLeft, grace: std::time::Duration) -> String {
    let what = match (left.terminals, left.tabs) {
        (terminals, 0) => crate::text::count_of(terminals, "closing terminal"),
        (0, tabs) => crate::text::count_of(tabs, "closing tab"),
        (terminals, tabs) => format!(
            "{} and {}",
            crate::text::count_of(terminals, "closing terminal"),
            crate::text::count_of(tabs, "closing tab")
        ),
    };
    format!(
        "Waiting up to {}s for {what} to exit before quitting; dux force-stops what is still \
         running after that.",
        grace.as_secs()
    )
}

impl Engine {
    /// Every terminal a person closed whose shell has not exited yet, by id, in
    /// manual order.
    pub fn closing_terminals(&self) -> Vec<(&str, &ClosingTerminal)> {
        let mut terminals: Vec<(&str, &ClosingTerminal)> = self
            .terminating_ptys
            .iter()
            .filter_map(|entry| match &entry.closing {
                Some(ClosingShell::Terminal(terminal)) => Some((entry.id.as_str(), terminal)),
                _ => None,
            })
            .collect();
        terminals.sort_by_key(|(id, terminal)| (terminal.sort_order, *id));
        terminals
    }

    /// The tabs of agent `session_id` a person closed whose program has not
    /// exited yet, by id, in strip order.
    pub fn closing_tabs_of(&self, session_id: &str) -> Vec<(&str, &ClosingTab)> {
        let mut tabs: Vec<(&str, &ClosingTab)> = self
            .terminating_ptys
            .iter()
            .filter_map(|entry| match &entry.closing {
                Some(ClosingShell::Tab(tab)) if tab.session_id == session_id => {
                    Some((entry.id.as_str(), tab))
                }
                _ => None,
            })
            .collect();
        tabs.sort_by_key(|(id, tab)| (tab.position, tab.created_ms, *id));
        tabs
    }

    /// What terminal or tab `id` was, while a person's close of it waits for
    /// its program to exit; `None` for anything else.
    pub fn closing_state(&self, id: &str) -> Option<&ClosingShell> {
        self.terminating_ptys
            .iter()
            .find(|entry| entry.id == id)
            .and_then(|entry| entry.closing.as_ref())
    }

    /// Agent `session_id`'s tabs as its strip draws them: its open tabs in
    /// strip order, and each closing one in the place it was closed from.
    pub fn strip_tab_ids(&self, session_id: &SessionIdRef) -> Vec<TabId> {
        let mut ids = self.ordered_tab_ids_for_session(session_id);
        let slot_position = self
            .slot_tab_positions
            .get(session_id.as_str())
            .copied()
            .unwrap_or(0);
        let position = |id: &TabId| match self.closing_state(id.as_str()) {
            Some(ClosingShell::Tab(tab)) => tab.position,
            Some(ClosingShell::Terminal(_)) | None => self
                .agent_tabs
                .get(id.as_ref_id())
                .map_or(slot_position, |tab| tab.sort_order),
        };
        for (id, tab) in self.closing_tabs_of(session_id.as_str()) {
            let at = ids
                .iter()
                .position(|open| position(open) > tab.position)
                .unwrap_or(ids.len());
            ids.insert(at, TabId::new(id));
        }
        ids
    }

    /// What kind of thing closing `id` is, and the name its sentences give it:
    /// a terminal's label, or a tab's number on its agent's strip.
    pub fn closing_prose_parts(&self, id: &str) -> Option<(ClosingKind, String)> {
        Some(match self.closing_state(id)? {
            ClosingShell::Terminal(terminal) => (ClosingKind::Terminal, terminal.label.clone()),
            ClosingShell::Tab(tab) => (
                ClosingKind::Tab,
                self.tab_prose_label(SessionIdRef::new(&tab.session_id), TabIdRef::new(id))
                    .unwrap_or_else(|| id.to_string()),
            ),
        })
    }

    /// What a person hears when they ask anything of closing `id` but its
    /// force-stop, on every surface: a warning, since what they asked did
    /// nothing, and the terminal UI shows a warning at once where it queues an
    /// info behind the close's own busy.
    pub fn already_closing_status(&self, id: &str) -> Option<StatusUpdate> {
        let (kind, label) = self.closing_prose_parts(id)?;
        Some(StatusUpdate::warning(StatusText::from(
            crate::closing_prose::already_closing_prose(kind, &label),
        )))
    }

    /// What a tab's close did to agent `session_id`, said last in its final,
    /// when it still holds: nothing when the agent is gone or being deleted,
    /// or when it was reopened, or its other tabs stopped, since the close.
    pub(crate) fn closed_tab_tail(
        &self,
        session_id: &str,
        effect: super::ClosedTabEffect,
    ) -> StatusText {
        let gone = self.session_by_id(session_id).is_none()
            || self.closing_sessions.contains(session_id)
            || self.pending_deletions.contains(session_id);
        let holds = !gone
            && match effect {
                super::ClosedTabEffect::Detached => !self.any_tab_active(session_id),
                super::ClosedTabEffect::OthersRunning => self.any_tab_active(session_id),
                super::ClosedTabEffect::Nothing => false,
            };
        if holds {
            effect.sentence()
        } else {
            StatusText::default()
        }
    }

    /// The folder closing terminal or tab `id` was started in, which a
    /// standalone terminal's row names; `None` for anything else.
    pub fn closing_spawn_dir(&self, id: &str) -> Option<&std::path::Path> {
        self.terminating_ptys
            .iter()
            .find(|entry| entry.id == id && entry.closing.is_some())
            .map(|entry| entry.client.spawn_dir())
    }

    /// The sentence that confirms the close of tab `tab_id` of agent
    /// `session_id` just now: named `closed_label` as it left, unless a tab of
    /// the strip holds that name now, else by `provider` and what it `was`,
    /// and with the tab that took its first place, `promoted`, named as the
    /// strip reads now.
    pub(crate) fn closed_tab_notice(
        &self,
        session_id: &SessionIdRef,
        tab_id: &str,
        closed_label: Option<&str>,
        provider: Option<&ProviderKind>,
        was: ClosedTabWas,
        promoted: Option<&TabId>,
    ) -> StatusText {
        let strip = self.tab_strip_labels(session_id);
        let successor = promoted.and_then(|id| tab_name_on(&strip, id.as_str()));
        closed_tab_sentence(
            unheld(closed_label, &strip, tab_id),
            provider
                .map(|provider| crate::agent_tabs::prose_tab_label(provider.as_str()))
                .as_deref(),
            was,
            match (promoted, &successor) {
                (None, _) => FirstPlace::NotFirst,
                (Some(_), Some(successor)) => FirstPlace::TakenBy(successor),
                (Some(_), None) => FirstPlace::Unknown,
            },
        )
    }

    /// The number the next person's close of terminals closes them under.
    pub(crate) fn next_close_seq(&self) -> u64 {
        self.closing_terminals()
            .into_iter()
            .map(|(_, terminal)| terminal.close_seq)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// What terminal row `row_id` is named and sorted by while none of its
    /// tabs is open: the tabs the last close took were its open tabs then;
    /// `None` while any tab of it is open, or when none of its tabs is closing.
    pub fn closing_row_keys(&self, row_id: &str) -> Option<ClosingRowKeys<'_>> {
        let row = self.terminal_rows.get(row_id)?;
        if row
            .tabs
            .iter()
            .any(|tab| self.companion_terminals.contains_key(tab.as_str()))
        {
            return None;
        }
        let tabs: Vec<&ClosingTerminal> = row
            .tabs
            .iter()
            .filter_map(|tab| match self.closing_state(tab) {
                Some(ClosingShell::Terminal(terminal)) => Some(terminal),
                Some(ClosingShell::Tab(_)) | None => None,
            })
            .collect();
        let last = tabs.iter().map(|tab| tab.close_seq).max()?;
        let closed_last: Vec<&&ClosingTerminal> =
            tabs.iter().filter(|tab| tab.close_seq == last).collect();
        Some(ClosingRowKeys {
            name: &closed_last.first()?.label,
            created_at: closed_last.iter().map(|tab| tab.created_at).min()?,
            updated_at: closed_last.iter().map(|tab| tab.updated_at).max()?,
        })
    }

    /// Whether every tab of terminal row `row_id` is closing, which is when the
    /// row reads Closing.
    pub fn terminal_row_is_closing(&self, row_id: &str) -> bool {
        self.terminal_rows
            .get(row_id)
            .is_some_and(|row| row.tabs.iter().all(|tab| self.closing_state(tab).is_some()))
    }

    /// Start following a close of `ids` under `key` and hand back its busy,
    /// registered as live work.
    pub(crate) fn begin_pending_close(
        &mut self,
        key: String,
        ids: impl IntoIterator<Item = String>,
        closed: ClosedThing,
    ) -> ClosingBusy {
        self.live_status_keys.register(&key);
        let busy = ClosingBusy {
            key: key.clone(),
            message: closed.busy(),
            scope: self.current_origin.clone(),
        };
        self.pending_closes.push(PendingClose {
            key,
            pending_ids: ids.into_iter().collect(),
            closed,
            forced_at_deadline: HashSet::new(),
            forced_on_request: HashSet::new(),
            outcome_said: None,
            grace_seconds: self.individual_close_grace().as_secs(),
            scope: self.current_origin.clone(),
        });
        busy
    }

    /// A person closed `id` again while it was closing: with `force` its program
    /// is force-stopped now and leaves at the next reap; without, nothing changes.
    /// `None` when `id` is not closing.
    pub(crate) fn close_closing(&mut self, id: &str, on: OnClosing) -> Option<StatusUpdate> {
        let shell = self.closing_state(id)?.clone();
        if on == OnClosing::Leave {
            return self.already_closing_status(id);
        }
        Some(self.force_stop_closing(id, &shell).0)
    }

    /// Force-stop closing `id` now, as a person asked, and answer the busy of
    /// the close that follows it; one is started when none does, so the
    /// reaper still says how it ended. A program that already exited by itself
    /// is not force-stopped, and the answer's `bool` says whether this one was.
    fn force_stop_closing(&mut self, id: &str, shell: &ClosingShell) -> (StatusUpdate, bool) {
        let label = self
            .closing_prose_parts(id)
            .map_or_else(|| id.to_string(), |(_, label)| label);
        let found = self
            .pending_closes
            .iter()
            .position(|close| close.pending_ids.contains(id));
        let index = found.unwrap_or_else(|| {
            self.begin_pending_close(
                close_pty_status_key(id),
                [id.to_string()],
                ClosedThing::of(shell, id, label.clone()),
            );
            self.pending_closes.len() - 1
        });
        let forced = self.force_stop_terminating(id);
        let close = &mut self.pending_closes[index];
        // A tab is named by its number now, which a tab that left since the
        // close may have changed.
        if let ClosedThing::Tab { label: named, .. } = &mut close.closed {
            *named = label;
        }
        let busy = if forced {
            close.forced_on_request.insert(id.to_string());
            close.closed.force_busy(close.forced_on_request.len())
        } else {
            close.closed.busy()
        };
        let status = StatusUpdate::busy(busy)
            .with_key(close.key.clone())
            .with_scope(close.scope.clone());
        (status, forced)
    }

    /// Force-stop terminating `id` unless it already exited, leaving it for
    /// the reaper, due now; whether it was force-stopped.
    fn force_stop_terminating(&mut self, id: &str) -> bool {
        let now = Instant::now();
        let mut forced = false;
        for entry in &mut self.terminating_ptys {
            if entry.id == id {
                if !super::lifecycle::pty_has_exited(&mut entry.client) {
                    entry.client.force_terminate();
                    forced = true;
                }
                entry.deadline = now;
            }
        }
        forced
    }

    /// The ids of every program a person's close is waiting for: the ones
    /// drawn as closing, and a removed project's closing terminals, which are
    /// no longer drawn but whose closes still wait.
    pub(crate) fn awaited_by_a_close(&self) -> HashSet<String> {
        self.terminating_ptys
            .iter()
            .filter(|entry| entry.closing.is_some())
            .map(|entry| entry.id.clone())
            .chain(
                self.pending_closes
                    .iter()
                    .flat_map(|close| close.pending_ids.iter().cloned()),
            )
            .collect()
    }

    /// How many programs a person closed are still running, which a quit
    /// waits for.
    pub fn closing_programs_left(&mut self) -> ClosingLeft {
        let awaited = self.awaited_by_a_close();
        let mut left = ClosingLeft::default();
        for entry in &mut self.terminating_ptys {
            if !awaited.contains(&entry.id) || super::lifecycle::pty_has_exited(&mut entry.client) {
                continue;
            }
            match entry.kind {
                super::lifecycle::PrunedPtyKind::Agent => left.tabs += 1,
                super::lifecycle::PrunedPtyKind::Terminal => left.terminals += 1,
            }
        }
        left
    }

    /// Force-stop every program a person closed that is still running, at the
    /// end of the quit's wait, leaving each for the reaper, due now, and marking
    /// it on its close so no final calls it a clean exit.
    pub(crate) fn force_stop_closing_programs(&mut self) {
        for id in self.awaited_by_a_close() {
            if self.force_stop_terminating(&id) {
                for close in &mut self.pending_closes {
                    if close.pending_ids.contains(&id) {
                        close.forced_on_request.insert(id.clone());
                    }
                }
            }
        }
    }

    /// Force-stop every tab and terminal of agent `session_id` that is closing,
    /// as deleting it does. No surface shows the closes it force-stops end:
    /// the delete says how it ended.
    pub(crate) fn force_stop_closing_of(&mut self, session_id: &str) {
        let closing: Vec<(String, ClosingShell)> = self
            .terminating_ptys
            .iter()
            .filter_map(|entry| {
                let shell = entry.closing.as_ref()?;
                (shell.session_id() == Some(session_id)).then(|| (entry.id.clone(), shell.clone()))
            })
            .collect();
        self.force_stop_closing_unsaid(&closing, SaidBy::Delete);
    }

    /// Force-stop every tab of agent `session_id` that is closing, as the
    /// agent's force stop does, answering how many were force-stopped. No
    /// surface shows their closes end, since the force stop counts them.
    pub(crate) fn force_stop_closing_tabs_of(&mut self, session_id: &str) -> usize {
        let closing: Vec<(String, ClosingShell)> = self
            .closing_tabs_of(session_id)
            .into_iter()
            .map(|(id, tab)| (id.to_string(), ClosingShell::Tab(tab.clone())))
            .collect();
        self.force_stop_closing_unsaid(&closing, SaidBy::ForceStop)
    }

    /// Force-stop each of `closing` that has not exited, for the action
    /// `said_by` that says how it ended itself, so no surface shows the closes
    /// of the ones it force-stopped end; how many it force-stopped.
    fn force_stop_closing_unsaid(
        &mut self,
        closing: &[(String, ClosingShell)],
        said_by: SaidBy,
    ) -> usize {
        let mut forced = 0;
        for (id, shell) in closing {
            if !self.force_stop_closing(id, shell).1 {
                continue;
            }
            forced += 1;
            for close in &mut self.pending_closes {
                if close.pending_ids.contains(id) {
                    close.outcome_said = Some(said_by);
                }
            }
        }
        forced
    }

    /// Project `project_id` is leaving dux: its closing terminals leave its
    /// rows and are no longer drawn, and their closes go on to their finals.
    pub(crate) fn let_closing_terminals_of_project_go(&mut self, project_id: &str) {
        let mut leaving = Vec::new();
        for entry in &mut self.terminating_ptys {
            if let Some(ClosingShell::Terminal(terminal)) = &entry.closing
                && terminal.owner.closed_by_project_removal(project_id)
            {
                entry.closing = None;
                leaving.push(entry.id.clone());
            }
        }
        for id in leaving {
            self.terminal_rows.leave(&id);
        }
    }

    /// [`Self::close_closing`] for tab `tab_id` of agent `session_id`; `None`
    /// when it is not one of that agent's closing tabs.
    pub(crate) fn close_closing_tab(
        &mut self,
        session_id: &str,
        tab_id: &str,
        on: OnClosing,
    ) -> Option<StatusUpdate> {
        match self.closing_state(tab_id)? {
            ClosingShell::Tab(tab) if tab.session_id == session_id => {
                self.close_closing(tab_id, on)
            }
            ClosingShell::Tab(_) | ClosingShell::Terminal(_) => None,
        }
    }

    /// Settle the closes waiting on `reaped`, answering the finals of those whose
    /// last program is gone, which name a closed tab as `as_left` read and the
    /// tab that took its first place as the strip reads now it is gone, and the
    /// busies, said again, of the tab closes still waiting whose tab the strip
    /// now names otherwise; a reaped terminal leaves its row.
    pub(crate) fn settle_pending_closes(
        &mut self,
        reaped: &[String],
        forced: &HashSet<String>,
        as_left: &ClosingTabStrips,
    ) -> (Vec<super::ResolvedFinal>, Vec<StatusUpdate>) {
        let once_gone = if reaped.is_empty() {
            ClosingTabStrips::new()
        } else {
            self.closing_tab_strips()
        };
        for id in reaped {
            self.terminal_rows.leave(id);
            for close in &mut self.pending_closes {
                if close.pending_ids.remove(id) && forced.contains(id) {
                    close.forced_at_deadline.insert(id.clone());
                }
            }
        }
        let (done, waiting): (Vec<PendingClose>, Vec<PendingClose>) =
            std::mem::take(&mut self.pending_closes)
                .into_iter()
                .partition(|close| close.pending_ids.is_empty());
        self.pending_closes = waiting;
        let busies = self
            .pending_closes
            .iter_mut()
            .filter_map(|close| close.renamed_busy(&once_gone))
            .collect();
        let finals = done
            .iter()
            .map(|close| close.resolved(self, as_left, &once_gone))
            .collect();
        (finals, busies)
    }

    /// The strip labels of every agent a pending tab close belongs to, which a
    /// reap reads both before and after it takes the reaped tabs off.
    pub(crate) fn closing_tab_strips(&self) -> ClosingTabStrips {
        let mut strips = ClosingTabStrips::new();
        for close in &self.pending_closes {
            if let ClosedThing::Tab { session_id, .. } = &close.closed
                && !strips.contains_key(session_id)
            {
                let strip = self.tab_strip_labels(SessionIdRef::new(session_id));
                strips.insert(session_id.clone(), strip);
            }
        }
        strips
    }
}
