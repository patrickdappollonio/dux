//! Terminals and agent tabs a person closed whose program has not exited yet.
//! Their process waits in `terminating_ptys`, carrying what a surface draws in
//! their place; the reaper is the one place a closing thing leaves.

use std::collections::HashSet;
use std::time::Instant;

use chrono::{DateTime, Utc};

use super::{Engine, StatusUpdate};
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
}

/// An agent's tab a person closed, as the agent's strip draws it until its
/// program exits. Its stored row is already gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosingTab {
    /// The agent the tab belonged to.
    pub session_id: String,
    /// Its strip label as it read when it was closed.
    pub label: String,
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
    /// The ids force-stopped because a person asked, closing them again or
    /// deleting their agent.
    pub(crate) forced_on_request: HashSet<String>,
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
        label: String,
        /// The sentence that confirms the close once its program is gone.
        closed: StatusText,
    },
}

/// Whether a person closed a terminal, or its owner's end took it along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClosedBy {
    Person,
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

fn terminal_forced_text(label: &str, grace_seconds: u64) -> StatusText {
    crate::status_text![
        "Terminal ",
        q(label),
        format!(
            " did not exit within {grace_seconds} seconds, so dux force-stopped it. Anything \
             that was running in it is gone."
        )
    ]
}

impl ClosedThing {
    /// What a close of the closing `shell` alone closed.
    fn of(shell: &ClosingShell) -> Self {
        match shell {
            ClosingShell::Terminal(terminal) => Self::Terminal {
                label: terminal.label.clone(),
            },
            ClosingShell::Tab(tab) => {
                let label = crate::agent_tabs::prose_tab_label(&tab.label);
                Self::Tab {
                    closed: crate::status_text!["Closed the ", n(label), " tab."],
                    label,
                }
            }
        }
    }

    fn busy(&self) -> StatusText {
        match self {
            Self::Terminal { label } => crate::status_text!["Closing terminal ", q(label), "…"],
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text!["Closing terminal ", q(name), "…"],
                Some(others) => {
                    crate::status_text!["Closing terminal ", q(name), format!(" and {others}…")]
                }
            },
            Self::Tab { label, .. } => crate::status_text!["Closing the ", n(label), " tab…"],
        }
    }

    /// The busy of a force-stop of `forcing` of this close's programs.
    fn force_busy(&self, forcing: usize) -> StatusText {
        match self {
            Self::Terminal { label } => {
                crate::status_text!["Force-stopping terminal ", q(label), "…"]
            }
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text!["Force-stopping terminal ", q(name), "…"],
                Some(others) if forcing < *tabs => crate::status_text![
                    format!("Force-stopping {forcing} of the shells of terminal "),
                    q(name),
                    format!(" and {others}…")
                ],
                Some(others) => crate::status_text![
                    "Force-stopping terminal ",
                    q(name),
                    format!(" and {others}…")
                ],
            },
            Self::Tab { label, .. } => {
                crate::status_text!["Force-stopping the program of the ", n(label), " tab…"]
            }
        }
    }

    fn clean_final(&self) -> super::Final {
        super::Final::info(match self {
            Self::Terminal { label } => super::closed_terminal_notice(label),
            Self::TerminalRow { name, tabs } => super::closed_terminal_row_notice(name, *tabs),
            Self::Tab { closed, .. } => closed.clone(),
        })
    }

    /// The final when `forced` of this close's programs did not exit within
    /// the wait.
    fn forced_final(&self, grace_seconds: u64, forced: usize) -> super::Final {
        super::Final::warning(match self {
            Self::Terminal { label } => terminal_forced_text(label, grace_seconds),
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => terminal_forced_text(name, grace_seconds),
                Some(others) if forced < *tabs => crate::status_text![
                    "Closed terminal ",
                    q(name),
                    format!(
                        " and {others}. {forced} of their shells did not exit within \
                         {grace_seconds} seconds, so dux force-stopped {}. Anything that was \
                         running in them is gone.",
                        if forced == 1 { "it" } else { "them" }
                    )
                ],
                Some(others) => crate::status_text![
                    "Terminal ",
                    q(name),
                    format!(
                        " and {others} did not all exit within {grace_seconds} seconds, so dux \
                         force-stopped them. Anything that was running in them is gone."
                    )
                ],
            },
            Self::Tab { closed, .. } => crate::status_text![
                closed.clone(),
                format!(
                    " Its program did not exit within {grace_seconds} seconds, so dux \
                     force-stopped it."
                )
            ],
        })
    }

    /// The final when `forced` of this close's programs were force-stopped and
    /// a person asked for at least one of them.
    fn forced_on_request_final(&self, forced: usize) -> super::Final {
        super::Final::warning(match self {
            Self::Terminal { label } => crate::status_text![
                "Force-stopped terminal ",
                q(label),
                ". Anything that was running in it is gone."
            ],
            Self::TerminalRow { name, tabs } => match other_tabs(*tabs) {
                None => crate::status_text![
                    "Force-stopped terminal ",
                    q(name),
                    ". Anything that was running in it is gone."
                ],
                Some(others) if forced < *tabs => crate::status_text![
                    "Closed terminal ",
                    q(name),
                    format!(
                        " and {others}, and dux force-stopped {forced} of their shells. \
                         Anything that was running in them is gone."
                    )
                ],
                Some(others) => crate::status_text![
                    "Force-stopped terminal ",
                    q(name),
                    format!(" and {others}. Anything that was running in them is gone.")
                ],
            },
            Self::Tab { closed, .. } => {
                crate::status_text![closed.clone(), " dux force-stopped its program."]
            }
        })
    }
}

impl PendingClose {
    /// The final the reaper emits once the last program of this close is gone.
    pub(crate) fn resolved(&self) -> super::ResolvedFinal {
        let forced = self
            .forced_on_request
            .union(&self.forced_at_deadline)
            .count();
        let outcome = if !self.forced_on_request.is_empty() {
            self.closed.forced_on_request_final(forced)
        } else if forced > 0 {
            self.closed.forced_final(self.grace_seconds, forced)
        } else {
            self.closed.clean_final()
        };
        super::ResolvedFinal::new(self.key.clone(), outcome).with_scope(self.scope.clone())
    }
}

/// What a close of something already closing says when it is not forced.
fn already_closing(shell: &ClosingShell) -> StatusText {
    match shell {
        ClosingShell::Terminal(terminal) => crate::status_text![
            "Terminal ",
            q(terminal.label),
            " is already closing: dux is waiting for its shell to exit. Close it again to \
             force-stop it now."
        ],
        ClosingShell::Tab(tab) => crate::status_text![
            "The ",
            n(crate::agent_tabs::prose_tab_label(&tab.label)),
            " tab is already closing: dux is waiting for its program to exit. Close it again \
             to force-stop it now."
        ],
    }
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

    /// The folder closing terminal or tab `id` was started in, which a
    /// standalone terminal's row names; `None` for anything else.
    pub fn closing_spawn_dir(&self, id: &str) -> Option<&std::path::Path> {
        self.terminating_ptys
            .iter()
            .find(|entry| entry.id == id && entry.closing.is_some())
            .map(|entry| entry.client.spawn_dir())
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
            return Some(StatusUpdate::info(already_closing(&shell)));
        }
        Some(self.force_stop_closing(id, &shell))
    }

    /// Force-stop closing `id` now, as a person asked, and answer the busy of
    /// the close that follows it; one is started when none does, so the
    /// reaper still says how it ended.
    fn force_stop_closing(&mut self, id: &str, shell: &ClosingShell) -> StatusUpdate {
        let found = self
            .pending_closes
            .iter()
            .position(|close| close.pending_ids.contains(id));
        let index = found.unwrap_or_else(|| {
            self.begin_pending_close(
                close_pty_status_key(id),
                [id.to_string()],
                ClosedThing::of(shell),
            );
            self.pending_closes.len() - 1
        });
        let now = Instant::now();
        for entry in &mut self.terminating_ptys {
            if entry.id == id {
                entry.client.force_terminate();
                entry.deadline = now;
            }
        }
        let close = &mut self.pending_closes[index];
        close.forced_on_request.insert(id.to_string());
        StatusUpdate::busy(close.closed.force_busy(close.forced_on_request.len()))
            .with_key(close.key.clone())
            .with_scope(close.scope.clone())
    }

    /// Force-stop every tab and terminal of agent `session_id` that is closing,
    /// as deleting it does.
    pub(crate) fn force_stop_closing_of(&mut self, session_id: &str) {
        let closing: Vec<(String, ClosingShell)> = self
            .terminating_ptys
            .iter()
            .filter_map(|entry| {
                let shell = entry.closing.as_ref()?;
                (shell.session_id() == Some(session_id)).then(|| (entry.id.clone(), shell.clone()))
            })
            .collect();
        for (id, shell) in &closing {
            self.force_stop_closing(id, shell);
        }
    }

    /// Force-stop every tab of agent `session_id` that is closing, as the
    /// agent's force stop does, answering how many there were.
    pub(crate) fn force_stop_closing_tabs_of(&mut self, session_id: &str) -> usize {
        let closing: Vec<(String, ClosingShell)> = self
            .closing_tabs_of(session_id)
            .into_iter()
            .map(|(id, tab)| (id.to_string(), ClosingShell::Tab(tab.clone())))
            .collect();
        for (id, shell) in &closing {
            self.force_stop_closing(id, shell);
        }
        closing.len()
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
    /// last program is gone; a reaped terminal leaves its row.
    pub(crate) fn settle_pending_closes(
        &mut self,
        reaped: &[String],
        forced: &HashSet<String>,
    ) -> Vec<super::ResolvedFinal> {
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
        done.iter().map(PendingClose::resolved).collect()
    }
}
