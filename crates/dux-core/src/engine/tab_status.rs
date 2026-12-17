//! What each agent tab is doing: what its CLI reports through OSC 7501 once
//! one of its records counts, else dux's guess from the screen, `OSC 9;4`, the
//! bell and notifications.

use std::time::{Duration, Instant};

use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::known_cli::KnownCli;
use crate::program_status::{ProgramRecord, ProgramState, ProgramStatus};

use super::{AttentionIndicator, Engine};

/// How long a blocked report must stand before the tab needs the person, so a
/// prompt answered or taken back at once never lights the tab.
pub const BLOCKED_SETTLE: Duration = Duration::from_millis(500);

/// One tab's status, the one answer both surfaces and the command line read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabStatus {
    /// The tab is working.
    pub working: bool,
    /// The tab needs the person: its CLI waits on them, or finished a turn they
    /// have not looked at.
    pub needs_you: bool,
    /// The tab's last turn failed, and its CLI has reported nothing else since.
    pub failed: Option<TurnFailure>,
}

/// A last turn that failed, and whether somebody has looked at the tab since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TurnFailure {
    /// Somebody has looked at the tab since it failed.
    Seen,
    /// Nobody has looked at the tab since it failed.
    Unseen,
}

impl TabStatus {
    /// The status of an agent with this tab and `other`: each fact holds when it
    /// holds for either, so the agent's row climbs to its highest tab.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self {
            working: self.working || other.working,
            needs_you: self.needs_you || other.needs_you,
            failed: self.failed.max(other.failed),
        }
    }

    /// Whether the last turn failed, seen or not.
    pub fn turn_failed(&self) -> bool {
        self.failed.is_some()
    }

    /// Whether the last turn failed and nobody has looked since.
    pub fn turn_failed_unseen(&self) -> bool {
        self.failed == Some(TurnFailure::Unseen)
    }
}

/// Whether the person is at a tab: looking at it or typing into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
    Engaged,
    Away,
}

/// What a tab's records say of it, as one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

impl From<ProgramState> for Said {
    fn from(state: ProgramState) -> Self {
        match state {
            ProgramState::Idle => Self::Idle,
            ProgramState::Working { .. } => Self::Working,
            ProgramState::Done => Self::Done,
            ProgramState::Blocked { .. } => Self::Blocked,
            ProgramState::Error => Self::Error,
        }
    }
}

/// Which of a tab's records speaks for the tab itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnRecord {
    /// The record without an id; every record counts.
    Root,
    /// The record whose id is the tab's conversation, and the records beneath
    /// that id: no other record speaks for the tab.
    Conversation,
}

/// Which of its records speaks for a tab whose launch runs `cli`.
pub(crate) fn own_record(cli: Option<KnownCli>) -> OwnRecord {
    match cli {
        // Its records are of every conversation open in the folder, and the
        // record without an id sums them up.
        Some(cli) if cli == crate::known_cli::opencode::CLI => OwnRecord::Conversation,
        _ => OwnRecord::Root,
    }
}

/// What `status` says of its tab, `None` while no record counts. Of those that count,
/// any blocked one is blocked, else the tab's own decides, else a working one is working;
/// a conversation's tab with none left is idle when `had_own` names its conversation.
pub(crate) fn reading(
    status: &ProgramStatus,
    own: OwnRecord,
    conversation: Option<&str>,
    had_own: Option<&str>,
) -> Option<Said> {
    let own_id = match own {
        OwnRecord::Root => None,
        OwnRecord::Conversation => Some(conversation?),
    };
    let counts = |record: &&ProgramRecord| match own_id {
        None => true,
        Some(own_id) => record.id().is_some_and(|id| {
            id.strip_prefix(own_id)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        }),
    };
    let mut records = status.records().filter(counts).peekable();
    if records.peek().is_none() {
        return (own_id.is_some() && had_own == own_id).then_some(Said::Idle);
    }
    let mut working = false;
    for record in records {
        match Said::from(record.state()) {
            Said::Blocked => return Some(Said::Blocked),
            Said::Working => working = true,
            Said::Idle | Said::Done | Said::Error => {}
        }
    }
    if let Some(record) = status.get(own_id) {
        return Some(record.state().into());
    }
    Some(if working { Said::Working } else { Said::Idle })
}

/// What dux keeps of one tab's reports between ticks.
#[derive(Debug, Clone, Default)]
pub struct ReportedTab {
    /// The records as last copied from the tab's terminal.
    records: ProgramStatus,
    /// What counts now; `None` while no record does, and dux guesses.
    counted: Option<Said>,
    /// The conversation whose own record the tab has had.
    had_own: Option<String>,
    /// Since when the records have said blocked, which counts only once it lasted.
    blocked_since: Option<Instant>,
    /// A finished turn nobody has looked at.
    finished_unseen: bool,
    /// The last turn's failure.
    failed: Option<TurnFailure>,
}

impl ReportedTab {
    /// A tab whose CLI reported a failed turn, as the surfaces' tests need one.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn failed_turn(failure: TurnFailure) -> Self {
        Self {
            counted: Some(Said::Error),
            failed: Some(failure),
            ..Self::default()
        }
    }

    /// Take what the records say at `now`, `presence` saying whether the person
    /// looks at the tab or types into it.
    fn observe(
        &mut self,
        said: Option<Said>,
        now: Instant,
        presence: Presence,
        indicator: AttentionIndicator,
    ) {
        let counted = if said == Some(Said::Blocked) {
            let since = *self.blocked_since.get_or_insert(now);
            if now.duration_since(since) >= BLOCKED_SETTLE {
                said
            } else {
                self.counted
            }
        } else {
            self.blocked_since = None;
            said
        };
        let raises = indicator == AttentionIndicator::On && presence == Presence::Away;
        if counted != self.counted {
            match counted {
                None => {
                    self.finished_unseen = false;
                    self.failed = None;
                }
                Some(Said::Done) => {
                    self.finished_unseen |= raises;
                    self.failed = None;
                }
                Some(Said::Error) => {
                    self.failed = Some(if raises {
                        TurnFailure::Unseen
                    } else {
                        TurnFailure::Seen
                    });
                }
                Some(Said::Working) => {
                    // The CLI went on by itself: the finished turn is no longer the last.
                    self.finished_unseen = false;
                    self.failed = None;
                }
                Some(Said::Idle | Said::Blocked) => self.failed = None,
            }
            self.counted = counted;
        }
        if presence == Presence::Engaged || indicator == AttentionIndicator::Off {
            self.looked();
        }
    }

    /// The person looked at the tab: what they had not seen, they have.
    fn looked(&mut self) {
        self.finished_unseen = false;
        self.failed = self.failed.map(|_| TurnFailure::Seen);
    }

    /// The status this tab's reports give, `None` while dux guesses.
    fn status(&self, indicator: AttentionIndicator) -> Option<TabStatus> {
        let counted = self.counted?;
        let on = indicator == AttentionIndicator::On;
        Some(TabStatus {
            working: counted == Said::Working,
            needs_you: on && (counted == Said::Blocked || self.finished_unseen),
            failed: self
                .failed
                .map(|failure| if on { failure } else { TurnFailure::Seen }),
        })
    }
}

impl Engine {
    /// What the agent tab `tab_id` is doing, the one answer every reader of
    /// "working" and "needs you" asks.
    pub fn tab_status(&self, tab_id: &str) -> TabStatus {
        let tab = TabIdRef::new(tab_id);
        let reported = self
            .reported_tabs
            .get(tab)
            .filter(|_| self.program_runs(tab))
            .and_then(|reported| reported.status(self.attention_indicator()));
        reported.unwrap_or_else(|| TabStatus {
            working: self.screen_says_working(tab_id),
            needs_you: self.needs_attention.contains(tab),
            ..TabStatus::default()
        })
    }

    /// The status of an agent: the facts of its tabs, rolled up.
    pub fn session_status(&self, session_id: &str) -> TabStatus {
        let slot = self.slot_tab_id_of(SessionIdRef::new(session_id));
        self.agent_tabs
            .values()
            .filter(|tab| tab.session_id == session_id)
            .fold(self.tab_status(slot.as_str()), |status, tab| {
                status.or(self.tab_status(&tab.id))
            })
    }

    /// Whether the program launched in `tab` still runs: one that ended says
    /// nothing, also while a child of it keeps the terminal open.
    fn program_runs(&self, tab: &TabIdRef) -> bool {
        self.providers
            .get(tab)
            .is_some_and(|client| !client.is_exited() && client.reaped_at().is_none())
    }

    pub(super) fn attention_indicator(&self) -> AttentionIndicator {
        if self.config.ui.attention_indicator {
            AttentionIndicator::On
        } else {
            AttentionIndicator::Off
        }
    }

    /// Copy each tab's records that changed, at most once per tick, and take
    /// what they say now.
    pub(super) fn poll_program_status(&mut self, now: Instant) {
        let providers = &self.providers;
        self.reported_tabs
            .retain(|tab, _| providers.contains_key(tab));
        let tabs: Vec<TabId> = self.providers.keys().cloned().collect();
        let indicator = self.attention_indicator();
        for tab in tabs {
            let seen = self
                .reported_tabs
                .get(&tab)
                .map_or(0, |reported| reported.records.generation());
            if let Some(records) = self
                .providers
                .get(&tab)
                .and_then(|client| client.program_status_since(seen))
            {
                self.reported_tabs.entry(tab.clone()).or_default().records = records;
            }
            let Some(said) = self.said_by(&tab) else {
                if let Some(reported) = self.reported_tabs.get_mut(&tab) {
                    reported.observe(None, now, Presence::Away, indicator);
                }
                continue;
            };
            let presence =
                if super::attention_engaged(&self.agent_viewed, &self.pty_input, &tab, now) {
                    Presence::Engaged
                } else {
                    Presence::Away
                };
            let reported = self.reported_tabs.entry(tab.clone()).or_default();
            reported.observe(Some(said), now, presence, indicator);
            if reported.counted.is_some() {
                // From here the reports decide, so the guess's flag goes.
                self.needs_attention.remove(&tab);
            }
        }
    }

    /// What the records of `tab` say of it, `None` while none counts, its
    /// program has ended or its launch does not listen to its status.
    fn said_by(&mut self, tab: &TabIdRef) -> Option<Said> {
        let client = self.providers.get(tab)?;
        if !client.listens_to_status() || !self.program_runs(tab) {
            return None;
        }
        let own = own_record(self.launched_cli(tab));
        let conversation = match own {
            OwnRecord::Root => None,
            OwnRecord::Conversation => self.reported_conversation(tab),
        };
        let reported = self.reported_tabs.get_mut(tab)?;
        if let Some(id) = &conversation
            && reported.records.get(Some(id)).is_some()
        {
            reported.had_own = Some(id.clone());
        }
        reading(
            &reported.records,
            own,
            conversation.as_deref(),
            reported.had_own.as_deref(),
        )
    }

    /// The known CLI the program in `tab` was launched as, whether or not dux
    /// tracks its conversation.
    fn launched_cli(&self, tab: &TabIdRef) -> Option<KnownCli> {
        self.tracked_cli(tab).or_else(|| {
            let launched = &self.pinned_provider_configs.get(tab)?.config;
            crate::conversation::recognise::named_cli(&launched.command, launched.cli_setting())
        })
    }

    /// Whether `tab` has a record that counts, so its bell and notifications
    /// decide nothing.
    pub(super) fn tab_reports_status(&self, tab: &TabIdRef) -> bool {
        self.reported_tabs
            .get(tab)
            .is_some_and(|reported| reported.counted.is_some())
    }

    /// The person looked at `tab`: a finished turn and a failure are seen.
    pub(super) fn tab_looked_at(&mut self, tab: &TabIdRef) {
        if let Some(reported) = self.reported_tabs.get_mut(tab) {
            reported.looked();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(payloads: &[&str]) -> ProgramStatus {
        let mut status = ProgramStatus::default();
        for payload in payloads {
            let signal = crate::program_status::signal_in_osc(
                format!("7501;{payload}").as_bytes(),
                crate::program_status::Terminator::Bel,
                0,
            );
            match signal {
                Some(crate::program_status::StatusSignal::Report(report)) => status.apply(report),
                other => panic!("{payload} gave {other:?}"),
            }
        }
        status
    }

    #[test]
    fn a_blocked_record_anywhere_is_blocked_then_the_tabs_own_record_decides() {
        let root = |payloads: &[&str]| reading(&records(payloads), OwnRecord::Root, None, None);
        assert_eq!(root(&[]), None);
        assert_eq!(
            root(&["state=idle", "state=blocked:id=startup/trust"]),
            Some(Said::Blocked)
        );
        assert_eq!(
            root(&["state=done", "state=working:id=sub"]),
            Some(Said::Done)
        );
        assert_eq!(
            root(&["state=working:id=sub", "state=idle:id=other"]),
            Some(Said::Working),
            "with no record of its own, a working one is working"
        );
        assert_eq!(root(&["state=done:id=sub"]), Some(Said::Idle));
        assert_eq!(
            root(&["state=error", "state=clear"]),
            None,
            "nothing left counts"
        );
        assert_eq!(
            own_record(Some(crate::known_cli::claude::CLI)),
            OwnRecord::Root
        );
    }

    #[test]
    fn a_conversation_tab_reads_only_its_conversations_records() {
        let opencode = |payloads: &[&str], conversation, had_own| {
            reading(
                &records(payloads),
                own_record(Some(crate::known_cli::opencode::CLI)),
                conversation,
                had_own,
            )
        };
        assert_eq!(
            opencode(
                &[
                    "state=blocked",
                    "state=blocked:id=ses_b",
                    "state=working:id=ses_c"
                ],
                Some("ses_a"),
                None
            ),
            None,
            "the sum and another conversation's records are no record of the tab's"
        );
        assert_eq!(
            opencode(
                &[
                    "state=working",
                    "state=done:id=ses_a",
                    "state=blocked:id=ses_b"
                ],
                Some("ses_a"),
                None
            ),
            Some(Said::Done)
        );
        assert_eq!(
            opencode(
                &["state=idle:id=ses_a", "state=blocked:id=ses_a/child"],
                Some("ses_a"),
                None
            ),
            Some(Said::Blocked),
            "a record beneath the conversation counts"
        );
        assert_eq!(
            opencode(&["state=working:id=ses_ab"], Some("ses_a"), None),
            None,
            "an id that only starts like the conversation's is another"
        );
        assert_eq!(
            opencode(
                &["state=idle", "state=working:id=ses_b"],
                None,
                Some("ses_b")
            ),
            None,
            "with no conversation known, nothing counts"
        );
        assert_eq!(
            opencode(&["state=idle"], Some("ses_a"), Some("ses_a")),
            Some(Said::Idle),
            "the tab's own record was there and is gone"
        );
        assert_eq!(
            opencode(&["state=idle"], Some("ses_a"), Some("ses_b")),
            None,
            "another conversation's record was"
        );
    }

    #[test]
    fn an_error_is_a_failed_turn_until_the_cli_says_anything_else() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Working),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        tab.observe(
            Some(Said::Error),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        let failed = tab.status(AttentionIndicator::On).expect("reported");
        assert!(failed.turn_failed() && failed.turn_failed_unseen() && !failed.needs_you);

        tab.observe(
            Some(Said::Error),
            start,
            Presence::Engaged,
            AttentionIndicator::On,
        );
        let seen = tab.status(AttentionIndicator::On).expect("reported");
        assert!(seen.turn_failed() && !seen.turn_failed_unseen());

        tab.observe(
            Some(Said::Idle),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        assert_eq!(
            tab.status(AttentionIndicator::On),
            Some(TabStatus::default())
        );
    }

    #[test]
    fn a_failure_while_the_person_looks_is_seen_at_once() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Error),
            start,
            Presence::Engaged,
            AttentionIndicator::On,
        );
        let status = tab.status(AttentionIndicator::On).expect("reported");
        assert!(status.turn_failed() && !status.turn_failed_unseen());
    }

    #[test]
    fn idle_after_working_raises_nothing() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Working),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        assert!(
            tab.status(AttentionIndicator::On)
                .expect("reported")
                .working
        );
        tab.observe(
            Some(Said::Idle),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        assert_eq!(
            tab.status(AttentionIndicator::On),
            Some(TabStatus::default())
        );
    }

    #[test]
    fn working_lasts_for_as_long_as_the_cli_says_so() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Working),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        let later = start + Duration::from_secs(3600);
        tab.observe(
            Some(Said::Working),
            later,
            Presence::Away,
            AttentionIndicator::On,
        );
        assert!(
            tab.status(AttentionIndicator::On)
                .expect("reported")
                .working
        );
    }

    #[test]
    fn a_block_counts_from_the_tick_it_has_lasted_its_settle_time() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Working),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        tab.observe(
            Some(Said::Blocked),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        let just_before = start + BLOCKED_SETTLE.saturating_sub(Duration::from_millis(1));
        tab.observe(
            Some(Said::Blocked),
            just_before,
            Presence::Away,
            AttentionIndicator::On,
        );
        let waiting = tab.status(AttentionIndicator::On).expect("reported");
        assert!(waiting.working && !waiting.needs_you);
        tab.observe(
            Some(Said::Blocked),
            start + BLOCKED_SETTLE,
            Presence::Engaged,
            AttentionIndicator::On,
        );
        let blocked = tab.status(AttentionIndicator::On).expect("reported");
        assert!(blocked.needs_you && !blocked.working);
    }

    #[test]
    fn the_indicator_switched_off_silences_needs_you_and_the_unseen_failure() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Done),
            start,
            Presence::Away,
            AttentionIndicator::Off,
        );
        assert_eq!(
            tab.status(AttentionIndicator::Off),
            Some(TabStatus::default())
        );
        tab.observe(
            Some(Said::Error),
            start,
            Presence::Away,
            AttentionIndicator::Off,
        );
        let failed = tab.status(AttentionIndicator::Off).expect("reported");
        assert!(failed.turn_failed() && !failed.turn_failed_unseen());
        tab.observe(
            Some(Said::Blocked),
            start,
            Presence::Away,
            AttentionIndicator::Off,
        );
        tab.observe(
            Some(Said::Blocked),
            start + BLOCKED_SETTLE,
            Presence::Away,
            AttentionIndicator::Off,
        );
        assert!(
            !tab.status(AttentionIndicator::Off)
                .expect("reported")
                .needs_you
        );
        assert!(
            tab.status(AttentionIndicator::On)
                .expect("reported")
                .needs_you,
            "a block is a state, back once the indicator is"
        );
    }

    #[test]
    fn a_tab_whose_records_are_gone_is_guessed_and_keeps_nothing() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        tab.observe(
            Some(Said::Done),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        tab.observe(None, start, Presence::Away, AttentionIndicator::On);
        assert_eq!(tab.status(AttentionIndicator::On), None);
        tab.observe(
            Some(Said::Idle),
            start,
            Presence::Away,
            AttentionIndicator::On,
        );
        assert!(
            !tab.status(AttentionIndicator::On)
                .expect("reported")
                .needs_you
        );
    }
}
