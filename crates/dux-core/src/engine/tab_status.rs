//! What each agent tab is doing: what its CLI reports through OSC 7501, or what
//! dux's own plugin or hook reports for it, once one of them counts; else dux's
//! guess from the screen, `OSC 9;4`, the bell and notifications.

use std::time::{Duration, Instant};

use crate::conversation::report::TurnStatus;
use crate::ids::{SessionIdRef, TabId, TabIdRef};
use crate::known_cli::{KnownCli, NoticeWhileWorking, OwnRecord, ToldStatus};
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

/// What a tab's records, or dux's own plugin or hook, say of it, as one state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    /// The last turn was stopped by somebody, so its end raises nothing.
    Interrupted,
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

impl From<TurnStatus> for Said {
    fn from(status: TurnStatus) -> Self {
        match status {
            TurnStatus::Working => Self::Working,
            TurnStatus::Permission | TurnStatus::Question => Self::Blocked,
            TurnStatus::Finished => Self::Done,
            TurnStatus::Interrupted => Self::Interrupted,
            TurnStatus::Failed => Self::Error,
            TurnStatus::Idle => Self::Idle,
        }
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
            Said::Idle | Said::Done | Said::Error | Said::Interrupted => {}
        }
    }
    if let Some(record) = status.get(own_id) {
        return Some(record.state().into());
    }
    Some(if working { Said::Working } else { Said::Idle })
}

/// What dux's own plugin or hook last said of a tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Told {
    /// The conversation it spoke of, when it named one.
    pub(crate) conversation: Option<String>,
    /// What that conversation is doing; `None` when it could not tell.
    pub(crate) status: Option<TurnStatus>,
    /// When it said it, in milliseconds since the Unix epoch.
    pub(crate) time_ms: u64,
}

/// Which of a tab's sources speaks for it, and how it reads its records.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Listening<'tab> {
    /// Which record is the tab's own.
    pub(crate) own: OwnRecord,
    /// Where the plugin's or hook's status stands against the records.
    pub(crate) told: ToldStatus,
    /// The tab's conversation, as dux keeps it.
    pub(crate) conversation: Option<&'tab str>,
    /// The conversation whose own record the tab has had.
    pub(crate) had_own: Option<&'tab str>,
}

/// What a tab's `records` and its plugin's or hook's word `told` say of it, `None`
/// while neither counts.
pub(crate) fn said(
    records: &ProgramStatus,
    told: Option<&Told>,
    listening: Listening<'_>,
) -> Option<Said> {
    let told = told
        .filter(|told| match listening.own {
            OwnRecord::Root => true,
            OwnRecord::Conversation => {
                listening.conversation.is_some()
                    && told.conversation.as_deref() == listening.conversation
            }
        })
        .and_then(|told| told.status)
        .map(Said::from);
    let read = || {
        reading(
            records,
            listening.own,
            listening.conversation,
            listening.had_own,
        )
    };
    match listening.told {
        ToldStatus::BeforeRecords => told.or_else(read),
        ToldStatus::WithoutRecords if records.has_reported() => read(),
        ToldStatus::WithoutRecords => told,
    }
}

/// What dux keeps of one tab's reports between ticks.
#[derive(Debug, Clone, Default)]
pub struct ReportedTab {
    /// The records as last copied from the tab's terminal.
    records: ProgramStatus,
    /// What dux's own plugin or hook said last.
    told: Option<Told>,
    /// What the tab's sources said at the last tick.
    said: Option<Said>,
    /// What counts now; `None` while nothing does, and dux guesses.
    counted: Option<Said>,
    /// The conversation whose own record the tab has had.
    had_own: Option<String>,
    /// Since when the records have said blocked, which counts only once it lasted.
    blocked_since: Option<Instant>,
    /// Since when a turn's end has stood with nobody at the tab; it is a finished
    /// turn once it lasted the CLI's settle time.
    ending_since: Option<Instant>,
    /// A finished turn nobody has looked at.
    finished_unseen: bool,
    /// A question the CLI asks while it works on, which nobody has looked at.
    asking: bool,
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

    /// Take what the tab's sources say at `now`, `presence` saying whether the person
    /// looks at the tab or types into it; a turn's end counts once it lasted `settle`.
    fn observe(
        &mut self,
        said: Option<Said>,
        now: Instant,
        presence: Presence,
        indicator: AttentionIndicator,
        settle: Duration,
    ) {
        self.said = said;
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
            let was_working = self.counted == Some(Said::Working);
            self.ending_since = None;
            match counted {
                // Working, then idle or no record, with nobody at the tab: the turn ended.
                None | Some(Said::Idle) => {
                    self.failed = None;
                    if was_working && raises {
                        self.ending_since = Some(now);
                    }
                }
                Some(Said::Done) => {
                    self.failed = None;
                    if raises {
                        self.ending_since = Some(now);
                    }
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
                Some(Said::Blocked | Said::Interrupted) => self.failed = None,
            }
            if counted != Some(Said::Working) {
                self.asking = false;
            }
            self.counted = counted;
        }
        if let Some(since) = self.ending_since
            && now.duration_since(since) >= settle
        {
            self.ending_since = None;
            self.finished_unseen |= raises;
        }
        if presence == Presence::Engaged || indicator == AttentionIndicator::Off {
            self.looked();
        }
    }

    /// The CLI's program ended: nothing it said counts any more.
    fn ended(&mut self) {
        *self = Self {
            records: std::mem::take(&mut self.records),
            ..Self::default()
        };
    }

    /// The CLI sent a notification: a question while its sources say it works on.
    fn noticed(&mut self) {
        if self.said == Some(Said::Working) && self.counted == Some(Said::Working) {
            self.asking = true;
        }
    }

    /// The finished turn nobody has looked at, taken while nothing counts, so the
    /// guess's flag carries it.
    fn take_unseen_end(&mut self) -> bool {
        self.counted.is_none() && std::mem::take(&mut self.finished_unseen)
    }

    /// The person looked at the tab: what they had not seen, they have.
    fn looked(&mut self) {
        self.finished_unseen = false;
        self.asking = false;
        self.failed = self.failed.map(|_| TurnFailure::Seen);
    }

    /// The status this tab's reports give, `None` while dux guesses.
    fn status(&self, indicator: AttentionIndicator) -> Option<TabStatus> {
        let counted = self.counted?;
        let on = indicator == AttentionIndicator::On;
        Some(TabStatus {
            working: counted == Said::Working,
            needs_you: on && (counted == Said::Blocked || self.finished_unseen || self.asking),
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
    /// what its sources say now.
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
            let listens = self
                .providers
                .get(&tab)
                .is_some_and(crate::pty::PtyClient::listens_to_status);
            if !listens || !self.program_runs(&tab) {
                if let Some(reported) = self.reported_tabs.get_mut(&tab) {
                    reported.ended();
                }
                continue;
            }
            let cli = self.launched_cli(&tab);
            let said = self.said_by(&tab, cli);
            let presence =
                if super::attention_engaged(&self.agent_viewed, &self.pty_input, &tab, now) {
                    Presence::Engaged
                } else {
                    Presence::Away
                };
            let Some(reported) = self.reported_tabs.get_mut(&tab) else {
                continue;
            };
            let settle = cli.map_or_default(KnownCli::turn_end_settles_in);
            reported.observe(said, now, presence, indicator, settle);
            if reported.counted.is_some() {
                // From here the reports decide, so the guess's flag goes.
                self.needs_attention.remove(&tab);
            } else if reported.take_unseen_end() {
                self.needs_attention.insert(tab);
            }
        }
    }

    /// What the sources of `tab`, launched as `cli`, say of it, `None` while none counts.
    fn said_by(&mut self, tab: &TabIdRef, cli: Option<KnownCli>) -> Option<Said> {
        let own = cli.map_or_default(KnownCli::own_record);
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
        said(
            &reported.records,
            reported.told.as_ref(),
            Listening {
                own,
                told: cli.map_or_default(KnownCli::told_status),
                conversation: conversation.as_deref(),
                had_own: reported.had_own.as_deref(),
            },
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

    /// `tab`, whose reports decide, sent a notification at `now`: what it means is its
    /// CLI's answer, and a question asked while the person is at the tab is seen.
    pub(super) fn tab_noticed(&mut self, tab: &TabIdRef, now: Instant) {
        let means = self
            .launched_cli(tab)
            .map_or_default(KnownCli::notice_while_working);
        match means {
            NoticeWhileWorking::DecidesNothing => {}
            NoticeWhileWorking::Question => {
                if super::attention_engaged(&self.agent_viewed, &self.pty_input, tab, now) {
                    return;
                }
                if let Some(reported) = self.reported_tabs.get_mut(tab) {
                    reported.noticed();
                }
            }
        }
    }

    /// What dux's own plugin or hook in `tab` said; one older than the last it
    /// said changes nothing.
    pub(super) fn tab_told(&mut self, tab: &TabIdRef, told: Told) {
        if !self.providers.contains_key(tab) {
            return;
        }
        let reported = self.reported_tabs.entry(tab.to_owned()).or_default();
        if reported
            .told
            .as_ref()
            .is_some_and(|last| told.time_ms < last.time_ms)
        {
            return;
        }
        reported.told = Some(told);
    }

    /// The person looked at `tab`: a finished turn, a question and a failure are seen.
    pub(super) fn tab_looked_at(&mut self, tab: &TabIdRef) {
        if let Some(reported) = self.reported_tabs.get_mut(tab) {
            reported.looked();
        }
    }

    /// When dux's own plugin or hook in `tab` last spoke, as a test waits for it.
    #[cfg(test)]
    pub(crate) fn told_time_for_tests(&self, tab: &str) -> Option<u64> {
        self.reported_tabs
            .get(TabIdRef::new(tab))?
            .told
            .as_ref()
            .map(|told| told.time_ms)
    }

    /// A new run of `tab` starts: nothing a run before it said or left unseen counts.
    pub(super) fn tab_relaunched(&mut self, tab: &TabIdRef) {
        self.reported_tabs.remove(tab);
        self.needs_attention.remove(tab);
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
    }

    #[test]
    fn a_conversation_tab_reads_only_its_conversations_records() {
        let opencode = |payloads: &[&str], conversation, had_own| {
            reading(
                &records(payloads),
                OwnRecord::Conversation,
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
            Duration::ZERO,
        );
        tab.observe(
            Some(Said::Error),
            start,
            Presence::Away,
            AttentionIndicator::On,
            Duration::ZERO,
        );
        let failed = tab.status(AttentionIndicator::On).expect("reported");
        assert!(failed.turn_failed() && failed.turn_failed_unseen() && !failed.needs_you);

        tab.observe(
            Some(Said::Error),
            start,
            Presence::Engaged,
            AttentionIndicator::On,
            Duration::ZERO,
        );
        let seen = tab.status(AttentionIndicator::On).expect("reported");
        assert!(seen.turn_failed() && !seen.turn_failed_unseen());

        tab.observe(
            Some(Said::Idle),
            start,
            Presence::Away,
            AttentionIndicator::On,
            Duration::ZERO,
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
            Duration::ZERO,
        );
        let status = tab.status(AttentionIndicator::On).expect("reported");
        assert!(status.turn_failed() && !status.turn_failed_unseen());
    }

    /// Take `said` at `at`, with the indicator on and a turn's end settling in `settle`.
    fn see(
        tab: &mut ReportedTab,
        said: Option<Said>,
        at: Instant,
        presence: Presence,
        settle: Duration,
    ) {
        tab.observe(said, at, presence, AttentionIndicator::On, settle);
    }

    fn needs_you(tab: &ReportedTab) -> bool {
        tab.status(AttentionIndicator::On)
            .is_some_and(|status| status.needs_you)
    }

    #[test]
    fn working_then_idle_with_nobody_at_the_tab_is_a_finished_turn() {
        let start = Instant::now();
        for presence in [Presence::Away, Presence::Engaged] {
            let mut tab = ReportedTab::default();
            see(
                &mut tab,
                Some(Said::Working),
                start,
                presence,
                Duration::ZERO,
            );
            assert!(
                tab.status(AttentionIndicator::On)
                    .expect("reported")
                    .working
            );
            see(&mut tab, Some(Said::Idle), start, presence, Duration::ZERO);
            assert_eq!(
                needs_you(&tab),
                presence == Presence::Away,
                "{presence:?}: somebody at the tab interrupted it or saw it end"
            );
        }

        let mut tab = ReportedTab::default();
        see(
            &mut tab,
            Some(Said::Done),
            start,
            Presence::Engaged,
            Duration::ZERO,
        );
        see(
            &mut tab,
            Some(Said::Idle),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        assert!(
            !needs_you(&tab),
            "idle after anything but working is no turn's end"
        );
    }

    #[test]
    fn a_turn_end_counts_once_it_lasted_the_clis_settle_time() {
        let settle = Duration::from_millis(300);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut tab = ReportedTab::default();
        see(&mut tab, Some(Said::Working), at(0), Presence::Away, settle);
        see(&mut tab, Some(Said::Idle), at(10), Presence::Away, settle);
        see(&mut tab, Some(Said::Idle), at(200), Presence::Away, settle);
        assert!(!needs_you(&tab), "not yet lasted");
        see(
            &mut tab,
            Some(Said::Working),
            at(250),
            Presence::Away,
            settle,
        );
        see(&mut tab, Some(Said::Idle), at(400), Presence::Away, settle);
        see(&mut tab, Some(Said::Idle), at(650), Presence::Away, settle);
        assert!(!needs_you(&tab), "the settle time starts again at each end");
        see(&mut tab, Some(Said::Idle), at(700), Presence::Away, settle);
        assert!(needs_you(&tab));

        let mut done = ReportedTab::default();
        see(
            &mut done,
            Some(Said::Working),
            at(0),
            Presence::Away,
            settle,
        );
        see(&mut done, Some(Said::Done), at(10), Presence::Away, settle);
        assert!(!needs_you(&done), "a finish waits for it too");
        see(&mut done, Some(Said::Done), at(310), Presence::Away, settle);
        assert!(needs_you(&done));

        let mut looked = ReportedTab::default();
        see(
            &mut looked,
            Some(Said::Working),
            at(0),
            Presence::Away,
            settle,
        );
        see(
            &mut looked,
            Some(Said::Idle),
            at(10),
            Presence::Away,
            settle,
        );
        see(
            &mut looked,
            Some(Said::Idle),
            at(310),
            Presence::Engaged,
            settle,
        );
        assert!(
            !needs_you(&looked),
            "the person came back before it counted"
        );
    }

    #[test]
    fn an_interrupted_turn_raises_nothing() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        see(
            &mut tab,
            Some(Said::Working),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        see(
            &mut tab,
            Some(Said::Interrupted),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        assert_eq!(
            tab.status(AttentionIndicator::On),
            Some(TabStatus::default())
        );
    }

    #[test]
    fn a_notice_while_working_is_a_question_until_looked_at_or_another_state() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        see(
            &mut tab,
            Some(Said::Working),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        tab.noticed();
        let asking = tab.status(AttentionIndicator::On).expect("reported");
        assert!(
            asking.needs_you && asking.working,
            "it works on while it asks"
        );
        see(
            &mut tab,
            Some(Said::Working),
            start,
            Presence::Engaged,
            Duration::ZERO,
        );
        assert!(!needs_you(&tab), "looked at or typed into");

        tab.noticed();
        see(
            &mut tab,
            Some(Said::Idle),
            start,
            Presence::Engaged,
            Duration::ZERO,
        );
        see(
            &mut tab,
            Some(Said::Working),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        assert!(!needs_you(&tab), "another state ended the question");

        see(
            &mut tab,
            Some(Said::Done),
            start,
            Presence::Engaged,
            Duration::ZERO,
        );
        see(
            &mut tab,
            Some(Said::Done),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        tab.noticed();
        assert!(!needs_you(&tab), "a notice beside a finish asks nothing");

        let mut blocked = ReportedTab::default();
        see(
            &mut blocked,
            Some(Said::Working),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        see(
            &mut blocked,
            Some(Said::Blocked),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        blocked.noticed();
        let waiting = blocked.status(AttentionIndicator::On).expect("reported");
        assert!(
            waiting.working && !waiting.needs_you,
            "a notice beside a block that has not lasted asks nothing"
        );
    }

    fn told(conversation: Option<&str>, status: Option<TurnStatus>) -> Told {
        Told {
            conversation: conversation.map(str::to_string),
            status,
            time_ms: 1,
        }
    }

    #[test]
    fn a_word_before_records_wins_while_it_says_something_of_the_tabs_conversation() {
        let working = records(&["state=working:id=ses_a"]);
        let listening = Listening {
            own: OwnRecord::Conversation,
            told: ToldStatus::BeforeRecords,
            conversation: Some("ses_a"),
            had_own: None,
        };
        let finished = told(Some("ses_a"), Some(TurnStatus::Finished));
        assert_eq!(said(&working, Some(&finished), listening), Some(Said::Done));
        assert_eq!(
            said(&working, Some(&told(Some("ses_a"), None)), listening),
            Some(Said::Working),
            "a plugin that cannot tell leaves the record"
        );
        assert_eq!(
            said(
                &working,
                Some(&told(Some("ses_b"), Some(TurnStatus::Question))),
                listening
            ),
            Some(Said::Working),
            "another conversation's word is not the tab's"
        );
        assert_eq!(
            said(
                &working,
                Some(&finished),
                Listening {
                    conversation: None,
                    ..listening
                }
            ),
            None,
            "with no conversation known, neither counts"
        );
    }

    #[test]
    fn a_word_without_records_counts_only_until_the_first_record_came() {
        let listening = Listening {
            own: OwnRecord::Root,
            told: ToldStatus::WithoutRecords,
            conversation: None,
            had_own: None,
        };
        let permission = told(Some("any"), Some(TurnStatus::Permission));
        assert_eq!(
            said(&ProgramStatus::default(), Some(&permission), listening),
            Some(Said::Blocked)
        );
        assert_eq!(
            said(&records(&["state=working"]), Some(&permission), listening),
            Some(Said::Working)
        );
        assert_eq!(
            said(
                &records(&["state=idle", "state=clear"]),
                Some(&permission),
                listening
            ),
            None,
            "a record that came and went still came"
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
            Duration::ZERO,
        );
        let later = start + Duration::from_secs(3600);
        tab.observe(
            Some(Said::Working),
            later,
            Presence::Away,
            AttentionIndicator::On,
            Duration::ZERO,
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
            Duration::ZERO,
        );
        tab.observe(
            Some(Said::Blocked),
            start,
            Presence::Away,
            AttentionIndicator::On,
            Duration::ZERO,
        );
        let just_before = start + BLOCKED_SETTLE.saturating_sub(Duration::from_millis(1));
        tab.observe(
            Some(Said::Blocked),
            just_before,
            Presence::Away,
            AttentionIndicator::On,
            Duration::ZERO,
        );
        let waiting = tab.status(AttentionIndicator::On).expect("reported");
        assert!(waiting.working && !waiting.needs_you);
        tab.observe(
            Some(Said::Blocked),
            start + BLOCKED_SETTLE,
            Presence::Engaged,
            AttentionIndicator::On,
            Duration::ZERO,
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
            Duration::ZERO,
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
            Duration::ZERO,
        );
        let failed = tab.status(AttentionIndicator::Off).expect("reported");
        assert!(failed.turn_failed() && !failed.turn_failed_unseen());
        tab.observe(
            Some(Said::Blocked),
            start,
            Presence::Away,
            AttentionIndicator::Off,
            Duration::ZERO,
        );
        tab.observe(
            Some(Said::Blocked),
            start + BLOCKED_SETTLE,
            Presence::Away,
            AttentionIndicator::Off,
            Duration::ZERO,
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
    fn a_tab_whose_records_are_gone_hands_its_unseen_end_to_the_guess() {
        let start = Instant::now();
        let mut tab = ReportedTab::default();
        see(
            &mut tab,
            Some(Said::Done),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        see(&mut tab, None, start, Presence::Away, Duration::ZERO);
        assert_eq!(tab.status(AttentionIndicator::On), None);
        assert!(tab.take_unseen_end(), "the guess's flag carries it");
        see(
            &mut tab,
            Some(Said::Idle),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        assert!(!needs_you(&tab), "and the reports keep nothing of it");

        let mut working = ReportedTab::default();
        see(
            &mut working,
            Some(Said::Working),
            start,
            Presence::Away,
            Duration::ZERO,
        );
        see(&mut working, None, start, Presence::Away, Duration::ZERO);
        assert!(
            working.take_unseen_end(),
            "its own record gone ends the turn"
        );
    }
}
