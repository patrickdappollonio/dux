//! Following a Codex tab's conversation by its window title, and answering the person's choice
//! about dux's hook. The title is read from the terminal; what it means is learned from Codex's
//! files on a worker and applied as a report read from output, which the hook's reports override.

use std::collections::{HashMap, HashSet};

use crate::conversation::{ConversationId, Report, ReportEvent, ReportOrigin, TabStart};
use crate::engine::EventReaction;
use crate::ids::{TabId, TabIdRef};
use crate::known_cli::codex::{self, Settled, TitleOutcome};
use crate::storage::TabConversation;
use crate::worker::{AgentLaunchRequest, WorkerEvent};

use super::super::spawn_worker::{BackgroundSpawn, BackgroundWorkerSpec};
use super::super::{Engine, PrunedPtyKind};
use super::{ReportRejection, SaidMark};

/// What dux is still learning from Codex's files about tabs whose launch ended.
#[derive(Debug, Default)]
pub(super) struct CodexTabs {
    /// The number the next look at Codex's files gets.
    next_look: u64,
    /// Tabs whose files a worker is reading, with the newest look's number;
    /// their next start waits for that look.
    settling: HashMap<TabId, u64>,
    /// Per tab and provider, the newest look whose answer was taken or that began before the
    /// tab's newest launch of the provider; older looks change nothing.
    taken_up_to: HashMap<(TabId, String), u64>,
    /// Tabs and providers whose files were read since their last start, so the
    /// next start need not read them again.
    settled: HashSet<(TabId, String)>,
    /// What the look at the end of a tab's launch of a provider could not
    /// learn, looked for again before that provider's next start in the tab.
    left: HashMap<(TabId, String), codex::Unsettled>,
}

/// When a look at Codex's files runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LookWhen {
    /// When a launch ended: a cut id it cannot complete, or a history file it
    /// does not find, is looked for again before the tab's next start.
    LaunchEnded,
    /// Before a start: what it cannot learn is let go, and the start goes.
    BeforeStart,
}

impl Engine {
    pub(super) fn codex_follow_for(request: &AgentLaunchRequest) -> codex::TitleFollow {
        // A new agent's launch is begun after its worker ran, so its arguments
        // already say whether it passed the hook.
        let mut follow = codex::TitleFollow {
            codex_home: codex::launch_home(request),
            profile: codex::profile_arg(&request.provider_config.args),
            approval_unchecked: codex::asks_about_hook(
                &request.provider_config.args,
                &request.plan.args,
            ),
            notifies_for_dux: codex::notifies_for_dux(&request.plan.args),
            ..codex::TitleFollow::default()
        };
        if let TabStart::Reopen(id) = &request.plan.start {
            follow.saw(id);
        }
        follow
    }

    /// Whether a notification from `tab` is one its Codex sends only because dux's
    /// arguments made it notify always.
    pub(in crate::engine) fn codex_notifies_for_dux(&self, tab: &TabIdRef) -> bool {
        self.conversations
            .launches
            .get(tab)
            .and_then(|launch| launch.codex.as_ref())
            .is_some_and(|follow| follow.notifies_for_dux)
    }

    /// The launch of `request` started: whether its CLI runs tracked, and whether it
    /// passed Codex the hook, are known only now, because the launch worker decides them. One
    /// that runs untracked leaves the tab's record as it was and is worded as it runs.
    pub(crate) fn tracked_launch_ready(&mut self, request: &mut AgentLaunchRequest) {
        let Some(launch) = self
            .conversations
            .launches
            .get_mut(&request.tab_id)
            .filter(|launch| launch.launch_id == request.plan.launch_id)
        else {
            return;
        };
        if !request.plan.start.is_tracked() {
            self.take_back_new_record(&request.tab_id);
            self.drop_tracked_launch(&request.tab_id);
            self.word_untracked_run(request);
            return;
        }
        if let Some(follow) = launch.codex.as_mut() {
            follow.approval_unchecked =
                codex::asks_about_hook(&request.provider_config.args, &request.plan.args);
            follow.notifies_for_dux = codex::notifies_for_dux(&request.plan.args);
        }
    }

    /// A Codex title arrived in `tab_id`: read what it shows on a worker; a repeat is read again
    /// while a cut id is pending, since Codex may have written its file since.
    pub(super) fn follow_codex_title(
        &mut self,
        tab_id: &TabIdRef,
        text: &[u8],
    ) -> Result<(), ReportRejection> {
        let shows = codex::read_title(text)
            .ok_or_else(|| ReportRejection::Unreadable("it is not a Codex title".to_string()))?;
        let launch = self
            .conversations
            .launches
            .get_mut(tab_id)
            .ok_or(ReportRejection::NoLaunch)?;
        let launch_id = launch.launch_id;
        let follow = launch.codex.as_mut().ok_or(ReportRejection::NoLaunch)?;
        if follow.pending.is_none() && follow.last_title.as_deref() == Some(text) {
            return Err(ReportRejection::Repeat);
        }
        follow.last_title = Some(text.to_vec());
        follow.asked += 1;
        let seq = follow.asked;
        let check_approval = follow.approval_unchecked;
        let seen = follow.seen.clone();
        let codex_home = follow.codex_home.clone();
        let profile = follow.profile.clone();
        let at_ms = crate::conversation::now_ms();
        let tab_id = tab_id.to_owned();
        let _spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "codex-title".into(),
                in_flight_key: None,
                panic_event: None,
            },
            move |tx| {
                let outcome = codex::look_up_title(&shows, &seen, codex_home.as_deref());
                let approved = match (&outcome, codex_home.as_deref()) {
                    (TitleOutcome::Showing { id, .. } | TitleOutcome::Subagent(id), Some(home))
                        if check_approval =>
                    {
                        codex::approval_answer(home, profile.as_deref(), id)
                    }
                    _ => None,
                };
                let _ = tx.send(WorkerEvent::CodexTitleRead {
                    tab_id,
                    launch_id,
                    seq,
                    at_ms,
                    outcome,
                    approved,
                });
            },
        );
        Ok(())
    }

    /// Apply what a Codex title showed, unless a later title's answer came first.
    pub(crate) fn process_codex_title_read(
        &mut self,
        tab_id: &TabIdRef,
        launch_id: u64,
        seq: u64,
        at_ms: u64,
        outcome: TitleOutcome,
        approved: Option<bool>,
    ) -> EventReaction {
        let Some(launch) = self
            .conversations
            .launches
            .get_mut(tab_id)
            .filter(|launch| launch.launch_id == launch_id)
        else {
            return EventReaction::Nothing;
        };
        let provider = launch.provider.clone();
        let Some(follow) = launch.codex.as_mut() else {
            return EventReaction::Nothing;
        };
        let applied = follow.applied;
        // The hook reporting since proves it approved, whatever the file said.
        let declined = approved == Some(false) && follow.approval_unchecked;
        if approved.is_some() {
            follow.approval_unchecked = false;
        }
        let reaction = if declined {
            self.stop_offering_codex_hook(&provider)
        } else {
            EventReaction::Nothing
        };
        if seq <= applied {
            return reaction;
        }
        let Some(follow) = self
            .conversations
            .launches
            .get_mut(tab_id)
            .and_then(|launch| launch.codex.as_mut())
        else {
            return reaction;
        };
        follow.applied = seq;
        match outcome {
            TitleOutcome::Showing { id, used } => {
                follow.saw(&id);
                follow.pending = None;
                let report = Report {
                    origin: ReportOrigin::Output,
                    time_ms: at_ms,
                    pid: None,
                    event: ReportEvent::Showing { id, used },
                };
                if let Err(rejection) = self.accept_conversation_report(tab_id, launch_id, report) {
                    crate::logger::debug(&format!(
                        "a Codex title in tab {tab_id} changed nothing: {rejection}"
                    ));
                }
            }
            TitleOutcome::Subagent(id) => crate::logger::debug(&format!(
                "tab {tab_id} shows Codex subagent {id}, so its conversation stays"
            )),
            TitleOutcome::Pending(prefix) => {
                crate::logger::info(&format!(
                    "a Codex title in tab {tab_id} names a conversation starting {prefix} \
                     that dux cannot complete yet, so its record stays until it can"
                ));
                follow.pending = Some(prefix);
            }
        }
        reaction
    }

    /// Forget what dux is learning from Codex's files about `tab_id`, which is
    /// gone; a look still on its way then changes nothing.
    pub(crate) fn forget_gone_tab(&mut self, tab_id: &TabIdRef) {
        let codex = &mut self.conversations.codex;
        codex.settling.remove(tab_id);
        codex
            .taken_up_to
            .retain(|(tab, _), _| tab.as_ref_id() != tab_id);
        codex.settled.retain(|(tab, _)| tab.as_ref_id() != tab_id);
        codex.left.retain(|(tab, _), _| tab.as_ref_id() != tab_id);
    }

    /// A Codex launch of `provider` in `tab_id` began: every look started
    /// before it is older than what the launch records.
    pub(super) fn codex_launch_begun(&mut self, tab_id: &TabIdRef, provider: &str) {
        let codex = &mut self.conversations.codex;
        codex
            .taken_up_to
            .insert((tab_id.to_owned(), provider.to_string()), codex.next_look);
    }

    /// Whether the next start of `tab_id` waits for a look at Codex's files.
    pub(super) fn codex_settling(&self, tab_id: &TabIdRef) -> bool {
        self.conversations.codex.settling.contains_key(tab_id)
    }

    /// A Codex launch in `tab_id` ended: once its files are written, look for a pending cut id, a
    /// history file showing the conversation holds a message, and the person's hook answer; the
    /// next start waits.
    pub(super) fn settle_codex_launch(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        follow: codex::TitleFollow,
        showing: Option<ConversationId>,
    ) {
        let unused = self
            .session_store
            .tab_conversation(tab_id.as_str(), provider)
            .ok()
            .flatten()
            .filter(|row| row.cli == crate::known_cli::codex::CLI.as_str() && !row.used)
            .and_then(|row| {
                row.conversation_id
                    .as_deref()
                    .and_then(ConversationId::parse)
            });
        let unsettled = codex::Unsettled {
            codex_home: follow.codex_home,
            seen: follow.seen,
            pending: follow.pending,
            unused,
            approval_of: showing.filter(|_| follow.approval_unchecked),
            profile: follow.profile,
        };
        let left = codex::Unsettled {
            codex_home: unsettled.codex_home.clone(),
            seen: unsettled.seen.clone(),
            pending: unsettled.pending.clone(),
            ..codex::Unsettled::default()
        };
        let key = (tab_id.to_owned(), provider.to_string());
        self.conversations.codex.settled.remove(&key);
        self.conversations.codex.left.remove(&key);
        if !self.look_at_codex_files(tab_id, provider, unsettled, LookWhen::LaunchEnded)
            && left.pending.is_some()
        {
            self.conversations.codex.left.insert(key, left);
        }
    }

    /// Hold back a start of `request` that reads the tab's Codex record while Codex's files may
    /// still change it. Answers whether the start waits; it is decided again once the look is
    /// done. A look that cannot start holds nothing back.
    pub(super) fn codex_start_waits(&mut self, request: &mut AgentLaunchRequest) -> bool {
        let tab_id = request.tab_id.clone();
        let key = (tab_id.clone(), request.provider.as_str().to_string());
        let settled = self.conversations.codex.settled.remove(&key);
        if request.plan.cli != Some(crate::known_cli::codex::CLI) {
            return false;
        }
        let unused = match &request.plan.start {
            TabStart::New(Some(id)) => Some(id.clone()),
            TabStart::New(None) | TabStart::Reopen(_) | TabStart::ContinueOnce => None,
            TabStart::AsToday(_) | TabStart::Blocked(_) => return false,
        };
        if !self.codex_settling(&tab_id) {
            let left = self.conversations.codex.left.remove(&key);
            if settled {
                return false;
            }
            let left = left.unwrap_or_default();
            let unsettled = codex::Unsettled {
                codex_home: codex::launch_home(request),
                seen: left.seen,
                pending: left.pending,
                unused,
                approval_of: None,
                profile: None,
            };
            if !self.look_at_codex_files(
                &tab_id,
                request.provider.as_str(),
                unsettled,
                LookWhen::BeforeStart,
            ) {
                return false;
            }
        }
        request.plan.awaiting = Some(request.plan.asked);
        true
    }

    /// Read Codex's files for `unsettled` on a worker once the tab's stopping runs have gone,
    /// holding its next start until the answer is applied. Answers whether the look runs.
    fn look_at_codex_files(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        unsettled: codex::Unsettled,
        when: LookWhen,
    ) -> bool {
        if unsettled.is_empty() {
            return false;
        }
        // Codex saves a conversation as it shuts down, so the look waits for the
        // tab's own runs that are still stopping, each no longer than its reap.
        let stopping: Vec<_> = self
            .terminating_ptys
            .iter()
            .filter(|entry| entry.kind == PrunedPtyKind::Agent && entry.id == tab_id.as_str())
            .map(|entry| (entry.gone.signal(), entry.deadline))
            .collect();
        self.conversations.codex.next_look += 1;
        let look = self.conversations.codex.next_look;
        let panic_tab = tab_id.to_owned();
        let panic_provider = provider.to_string();
        let tab = tab_id.to_owned();
        let provider = provider.to_string();
        let spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "codex-settle".into(),
                in_flight_key: None,
                panic_event: Some(Box::new(move |_| WorkerEvent::CodexSettled {
                    tab_id: panic_tab,
                    provider: panic_provider,
                    look,
                    settled: Settled::default(),
                })),
            },
            move |tx| {
                for (gone, deadline) in stopping {
                    let bound = deadline.saturating_duration_since(std::time::Instant::now())
                        + crate::process_sessions::KILL_SETTLE;
                    gone.wait(bound);
                }
                let mut settled = codex::settle(&unsettled);
                if when == LookWhen::BeforeStart {
                    settled.left = codex::Unsettled::default();
                }
                let _ = tx.send(WorkerEvent::CodexSettled {
                    tab_id: tab,
                    provider,
                    look,
                    settled,
                });
            },
        );
        match spawned {
            BackgroundSpawn::Spawned => {
                self.conversations
                    .codex
                    .settling
                    .insert(tab_id.to_owned(), look);
                true
            }
            BackgroundSpawn::AlreadyInFlight | BackgroundSpawn::SpawnFailed => {
                crate::logger::warn(&format!(
                    "dux could not start reading Codex's files for tab {tab_id}, so its next \
                     start goes ahead with what dux knows"
                ));
                false
            }
        }
    }

    /// What look `look` at Codex's files said about `tab_id`: keep the conversation found to hold
    /// a message, stop the hook on a decline, and release the waiting starts once the newest look
    /// answered; an older look changes nothing.
    pub(crate) fn process_codex_settled(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        look: u64,
        settled: Settled,
    ) -> EventReaction {
        let newest = self.conversations.codex.settling.get(tab_id).copied();
        let mut reactions = Vec::new();
        if settled.approved == Some(false) {
            reactions.push(self.stop_offering_codex_hook(provider));
        }
        if newest.is_none_or(|newest| look > newest) {
            return reactions.pop().unwrap_or(EventReaction::Nothing);
        }
        let key = (tab_id.to_owned(), provider.to_string());
        let taken_up_to = self.conversations.codex.taken_up_to.get(&key).copied();
        if taken_up_to.is_none_or(|taken| look > taken) {
            self.conversations
                .codex
                .taken_up_to
                .insert(key.clone(), look);
            // Only a launch of this provider can have changed its record since.
            if let Some(id) = settled.used
                && self
                    .conversations
                    .launches
                    .get(tab_id)
                    .is_none_or(|launch| launch.provider != provider)
            {
                self.keep_used_codex_conversation(tab_id, provider, &id);
            }
            if !settled.left.is_empty() {
                self.conversations
                    .codex
                    .left
                    .insert(key.clone(), settled.left);
            }
        }
        if newest != Some(look) {
            return reactions.pop().unwrap_or(EventReaction::Nothing);
        }
        self.conversations.codex.settling.remove(tab_id);
        if !self.conversations.codex.left.contains_key(&key) {
            self.conversations.codex.settled.insert(key);
        }
        reactions.extend(self.dispatch_parked_launches());
        reactions.retain(|reaction| !matches!(reaction, EventReaction::Nothing));
        EventReaction::of_all(reactions)
    }

    fn keep_used_codex_conversation(&self, tab_id: &TabIdRef, provider: &str, id: &ConversationId) {
        let Ok(Some(row)) = self
            .session_store
            .tab_conversation(tab_id.as_str(), provider)
        else {
            return;
        };
        if row.cli != crate::known_cli::codex::CLI.as_str() {
            return;
        }
        let next = TabConversation {
            conversation_id: Some(id.as_str().to_string()),
            used: true,
            continue_once: false,
            ..row.clone()
        };
        if next != row
            && let Err(err) = self.session_store.put_tab_conversation(&next)
        {
            crate::logger::error(&format!(
                "could not save the conversation tab {tab_id} showed last: {err:#}"
            ));
        }
    }

    /// The person declined dux's hook in Codex: stop passing it for `provider`, write that to its
    /// block, say so once, and tell every surface the setting changed.
    fn stop_offering_codex_hook(&mut self, provider: &str) -> EventReaction {
        let Some(entry) = self.config.providers.commands.get_mut(provider) else {
            return EventReaction::Nothing;
        };
        if !entry.approves_hook() {
            return EventReaction::Nothing;
        }
        entry.approval_hook = Some(false);
        self.config_writer.save_lazy(self.config.clone());
        crate::logger::info(&format!(
            "dux's hook for provider {provider} was declined in Codex, so dux wrote \
             approval_hook = false to its block"
        ));
        let sentence = crate::prose::Prose::new()
            .text("You declined dux's hook in Codex for ")
            .name(provider)
            .text(", so dux stopped passing it and wrote ")
            .name("approval_hook = false")
            .text(" to its block in ")
            .name("config.toml")
            .text(". Its tabs still follow their conversation by Codex's window title. Set it to ")
            .name("true")
            .text(" to have Codex ask again.");
        self.say_once(
            &format!("codex_hook_declined:{provider}"),
            SaidMark::Elsewhere,
            sentence,
        );
        EventReaction::SettingsChanged
    }

    /// A report from Codex's hook: it ran, so the person approved it; the conversation it names
    /// was seen by this launch, and no cut id is pending any more.
    pub(super) fn codex_feature_report(&mut self, tab_id: &TabIdRef, id: &ConversationId) {
        if let Some(follow) = self
            .conversations
            .launches
            .get_mut(tab_id)
            .and_then(|launch| launch.codex.as_mut())
        {
            follow.saw(id);
            follow.pending = None;
            follow.approval_unchecked = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::conversation::report::{SocketEvent, SocketReport};
    use crate::engine::ResumeStart;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::ids::TabId;
    use crate::model::{ConversationStart, ProviderKind};

    const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/codex");
    const TAB: &str = "s1-slot";

    const A: &str = "01a27d29-197b-7ae1-a1cf-7b80a4684873";
    const B: &str = "01a27d29-7f15-7692-8ceb-9263b96e1e2f";

    /// An engine whose `codex` provider dux knows as Codex 0.177.4, with agent
    /// `s1` in `folder` on it.
    fn codex_engine(folder: &Path) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        // The stand-in's own name after `sh -c` would read as Codex's opening
        // prompt, which turns tracking off; these launches never run.
        engine
            .config
            .providers
            .commands
            .get_mut("codex")
            .expect("codex")
            .args
            .clear();
        engine.know_provider_cli_for_tests("codex", crate::known_cli::codex::CLI, "0.177.4");
        engine
            .projects
            .push(sample_project("p1", folder.to_string_lossy().as_ref()));
        let mut session = sample_session("s1", "p1", "feat");
        session.provider = ProviderKind::new("codex");
        session
            .workspace
            .as_managed_mut()
            .expect("managed")
            .worktree_path = folder.to_string_lossy().to_string();
        engine
            .session_store
            .create_session(&session)
            .expect("persist the agent");
        engine.sessions.push(session);
        (engine, tmp)
    }

    /// Begin a launch of the agent's first tab, as its dispatch does, reading
    /// Codex's files under `codex_home`.
    fn launch(
        engine: &mut Engine,
        start: ConversationStart,
        codex_home: &Path,
    ) -> AgentLaunchRequest {
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let request = engine.build_tab_launch_request(
            TabId::new(TAB),
            Some(ProviderKind::new("codex")),
            session,
            start,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(
            engine.begin_tracked_launch(&request).is_none(),
            "not blocked"
        );
        let launch = engine
            .conversations
            .launches
            .get_mut(TabIdRef::new(TAB))
            .expect("a tracked launch");
        launch.secret = SECRET.to_string();
        launch.codex.as_mut().expect("a Codex launch").codex_home = Some(codex_home.to_path_buf());
        request
    }

    /// A Codex home with a history file for each `(id, fixture)`.
    fn codex_home(files: &[(&str, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("home");
        let day = home.path().join("sessions/2026/12/15");
        std::fs::create_dir_all(&day).expect("day");
        for (id, fixture) in files {
            std::fs::copy(
                Path::new(FIXTURES).join(fixture),
                day.join(format!("rollout-2026-12-15T23-42-55-{id}.jsonl")),
            )
            .expect("copy");
        }
        home
    }

    /// Handle worker events until one `kind` has been handled, answering how
    /// the engine reacted to it.
    fn settle(engine: &mut Engine, kind: fn(&WorkerEvent) -> bool) -> EventReaction {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = engine.worker_rx.recv_timeout(left).expect("a worker event");
            let wanted = kind(&event);
            let reaction = engine.process_worker_event(event);
            if wanted {
                return reaction;
            }
        }
    }

    /// The tab's terminal shows `title`, and dux reads it.
    fn show_title(engine: &mut Engine, title: &str) -> EventReaction {
        engine
            .accept_terminal_report(TabIdRef::new(TAB), title.as_bytes(), Some(1), &|_| None)
            .expect("a title dux reads");
        settle(engine, |event| {
            matches!(event, WorkerEvent::CodexTitleRead { .. })
        })
    }

    fn hook(engine: &mut Engine, id: &str, time_ms: u64) {
        engine
            .judge_socket_report(&SocketReport {
                token: SECRET.to_string(),
                cli: "codex".to_string(),
                event: SocketEvent::Used,
                id: Some(id.to_string()),
                time_ms,
                transcript_path: None,
                status: None,
            })
            .expect("accepted");
    }

    fn recorded(engine: &Engine) -> (Option<String>, bool) {
        let row = engine
            .session_store
            .tab_conversation(TAB, "codex")
            .expect("read")
            .expect("a record");
        (row.conversation_id, row.used)
    }

    fn unnamed(id: &str) -> String {
        format!("{}... | {id}", &id[..29])
    }

    #[test]
    fn a_replay_of_recorded_titles_follows_every_switch_and_not_a_viewed_subagent() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[
            (A, "session-meta-cli.jsonl"),
            (
                "01a27d29-da84-7be0-8a38-d6423fdd8039",
                "session-meta-cli.jsonl",
            ),
            (
                "01a27d2a-143c-78f3-99c6-9871acb29662",
                "session-meta-subagent.jsonl",
            ),
        ]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        let recording =
            std::fs::read_to_string(Path::new(FIXTURES).join("titles.osc")).expect("fixture");
        let titles: Vec<String> = recording
            .lines()
            .filter_map(|line| {
                let (_, payload): (u64, String) = serde_json::from_str(line).expect("a line");
                payload.strip_prefix("0;").map(str::to_string)
            })
            .filter(|title| crate::known_cli::codex::is_title(title.as_bytes()))
            .collect();
        let fork = "01a27d29-da84-7be0-8a38-d6423fdd8039";
        // Start, two names, /new, /clear, /resume to a named one, /fork, a
        // rename, a viewed subagent and back.
        let expected = [
            A,
            A,
            A,
            B,
            "01a27d29-939f-7182-9e6d-f61da82275e5",
            A,
            fork,
            fork,
            fork,
            fork,
        ];
        assert_eq!(titles.len(), expected.len(), "{titles:#?}");
        for (title, id) in titles.iter().zip(expected) {
            show_title(&mut engine, title);
            assert_eq!(recorded(&engine).0.as_deref(), Some(id), "after {title}");
        }
        assert!(recorded(&engine).1, "a named conversation is used");
    }

    #[test]
    fn the_hook_wins_over_the_title_and_a_rename_in_the_title_does_not_take_it_back() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());

        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &unnamed(B));
        let ((), lines) = crate::logger::capture_for_test(|| hook(&mut engine, B, 100));
        assert_eq!(recorded(&engine), (Some(B.to_string()), true));
        assert!(
            !lines.iter().any(|line| line.contains("the hook wins")),
            "{lines:?}"
        );

        let ((), lines) = crate::logger::capture_for_test(|| hook(&mut engine, A, 200));
        assert_eq!(recorded(&engine).0.as_deref(), Some(A));
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.contains("the hook wins"))
                .count(),
            1,
            "{lines:?}"
        );

        show_title(&mut engine, &format!("{}... | Reply ok", &B[..29]));
        assert_eq!(
            recorded(&engine).0.as_deref(),
            Some(A),
            "the title still shows B, which it showed before the hook"
        );
    }

    /// Codex writes a conversation's history file.
    fn write_history(home: &Path, id: &str) {
        std::fs::copy(
            Path::new(FIXTURES).join("session-meta-cli.jsonl"),
            home.join(format!(
                "sessions/2026/12/15/rollout-2026-12-15T23-50-00-{id}.jsonl"
            )),
        )
        .expect("Codex writes the file");
    }

    fn named(id: &str) -> String {
        format!("{}... | Reply ok", &id[..29])
    }

    fn settled(event: &WorkerEvent) -> bool {
        matches!(event, WorkerEvent::CodexSettled { .. })
    }

    #[test]
    fn a_cut_id_left_pending_is_found_at_the_same_title_again_and_when_the_launch_ends() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        assert_eq!(recorded(&engine).0.as_deref(), Some(A), "B is pending");
        write_history(home.path(), B);
        show_title(&mut engine, &named(B));
        assert_eq!(recorded(&engine), (Some(B.to_string()), true));

        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        write_history(home.path(), B);
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        assert_eq!(recorded(&engine), (Some(B.to_string()), true));
    }

    #[test]
    fn a_conversation_codex_saved_before_its_name_showed_is_kept_when_the_launch_ends() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        assert_eq!(recorded(&engine), (Some(A.to_string()), false));
        write_history(home.path(), A);
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        assert_eq!(recorded(&engine), (Some(A.to_string()), true));
    }

    /// A conversation Codex saved stays the tab's when the person switches the
    /// tab to another provider before dux has looked at Codex's files.
    #[test]
    fn a_saved_conversation_is_kept_when_the_tab_switches_provider_before_the_look() {
        for (other, cli, version) in [
            ("claude", crate::known_cli::claude::CLI, "2.1.348"),
            ("codex-2", crate::known_cli::codex::CLI, "0.177.4"),
        ] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let home = codex_home(&[]);
            launch(&mut engine, ConversationStart::Fresh, home.path());
            show_title(&mut engine, &unnamed(A));
            write_history(home.path(), A);
            engine.forget_tracked_launch(TabIdRef::new(TAB));
            // The tab now runs another provider, launched before the look answers.
            let mut config =
                engine.config.providers.commands[if cli == crate::known_cli::codex::CLI {
                    "codex"
                } else {
                    other
                }]
                .clone();
            config.args.clear();
            engine
                .config
                .providers
                .commands
                .insert(other.to_string(), config);
            engine.know_provider_cli_for_tests(other, cli, version);
            let session = engine.session_by_id("s1").cloned().expect("agent");
            let request = engine.build_tab_launch_request(
                TabId::new(TAB),
                Some(ProviderKind::new(other)),
                session,
                ConversationStart::Fresh,
                (24, 80),
                crate::worker::AgentLaunchKind::StartupAutoReopen,
            );
            assert!(engine.begin_tracked_launch(&request).is_none(), "{other}");

            settle(&mut engine, settled);
            assert_eq!(recorded(&engine), (Some(A.to_string()), true), "{other}");
        }
    }

    /// Closing a tab, removing its row and a new tab whose first launch
    /// failed each make dux forget what it was learning from Codex's files
    /// about the tab.
    #[test]
    fn a_tab_that_goes_takes_what_dux_learns_about_it_along() {
        for how in ["closed", "row removed", "first launch failed"] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let tab = crate::engine::test_support::sample_tab("t2", "s1", "codex", 1);
            engine
                .session_store
                .insert_agent_tab(&tab)
                .expect("the tab");
            engine.agent_tabs.insert(TabId::new("t2"), tab);
            let key = (TabId::new("t2"), "codex".to_string());
            let codex = &mut engine.conversations.codex;
            codex.settling.insert(TabId::new("t2"), 1);
            codex.taken_up_to.insert(key.clone(), 1);
            codex.settled.insert(key.clone());
            codex.left.insert(key, codex::Unsettled::default());

            match how {
                "closed" => {
                    engine.close_tab("s1", "t2").expect("closed");
                }
                "row removed" => assert!(engine.remove_agent_tab_row("t2")),
                _ => {
                    let session = engine.session_by_id("s1").cloned().expect("agent");
                    let request = engine.build_tab_launch_request(
                        TabId::new("t2"),
                        Some(ProviderKind::new("codex")),
                        session,
                        ConversationStart::Fresh,
                        (24, 80),
                        crate::worker::AgentLaunchKind::Tab {
                            is_fresh: true,
                            status_message: crate::status_text::StatusText::default(),
                        },
                    );
                    engine.process_agent_launch_failed(crate::worker::AgentLaunchFailedData {
                        request,
                        message: "boom".into(),
                    });
                    assert!(!engine.agent_tabs.contains_key(TabIdRef::new("t2")));
                }
            }
            let codex = &engine.conversations.codex;
            assert!(
                codex.settling.is_empty()
                    && codex.taken_up_to.is_empty()
                    && codex.settled.is_empty()
                    && codex.left.is_empty(),
                "{how}: {codex:?}"
            );
        }
    }

    /// A stand-in for Codex, run by `sh`, which writes the arguments of each
    /// run to `record.args` in `dir` and then waits to be stopped.
    fn stand_in(engine: &mut Engine, dir: &Path) {
        stand_in_stopping_with(engine, dir, "exit 0");
    }

    /// [`stand_in`], running `on_stop` when it is asked to stop.
    fn stand_in_stopping_with(engine: &mut Engine, dir: &Path, on_stop: &str) {
        let record = dir.join("record.args");
        let script = format!(
            "trap '' HUP\ntrap '{on_stop}' TERM\nfor word in \"$@\"; do printf '%s\\n' \"$word\"; done > '{}'\n\
             sleep 30 &\nwait\n",
            record.display()
        );
        let config = engine
            .config
            .providers
            .commands
            .get_mut("codex")
            .expect("codex");
        config.command = "sh".to_string();
        // `sh` takes `-m` as `$0`; a plain word there would read as Codex's
        // opening prompt.
        config.args = vec!["-c".to_string(), script, "-m".to_string(), "o4".to_string()];
        config.cli = Some("codex".to_string());
        config.approval_hook = Some(false);
        engine.know_provider_cli_for_tests("codex", crate::known_cli::codex::CLI, "0.177.4");
    }

    /// Start the agent's first tab, resuming, as a restart does: the launch is
    /// held for a look at Codex's files, then goes. Answers the arguments the
    /// stand-in got.
    fn restart(engine: &mut Engine, dir: &Path, codex_home: &Path) -> Vec<String> {
        start_as(engine, dir, codex_home, ConversationStart::Resume)
    }

    /// [`restart`] for a start asked to be `requested`.
    fn start_as(
        engine: &mut Engine,
        dir: &Path,
        codex_home: &Path,
        requested: ConversationStart,
    ) -> Vec<String> {
        let (waited, args) = start_with(engine, dir, codex_home, "codex", requested);
        assert!(waited, "the start waits for the look");
        args
    }

    /// Start the agent's first tab with `provider`, asked to be `requested`:
    /// whether the start waited, and the arguments the stand-in got.
    fn start_with(
        engine: &mut Engine,
        dir: &Path,
        codex_home: &Path,
        provider: &str,
        requested: ConversationStart,
    ) -> (bool, Vec<String>) {
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.build_tab_launch_request(
            TabId::new(TAB),
            Some(ProviderKind::new(provider)),
            session,
            requested,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        request.env.push((
            "CODEX_HOME".into(),
            codex_home.to_string_lossy().into_owned(),
        ));
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatched");
        let waited = !engine.conversations.parked.is_empty();
        let record = dir.join("record.args");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&record)
                && text.ends_with('\n')
            {
                return (waited, text.lines().map(str::to_string).collect());
            }
            assert!(Instant::now() < deadline, "the stand-in never ran");
            std::thread::sleep(Duration::from_millis(20));
            let _ = engine
                .worker_rx
                .recv_timeout(Duration::from_millis(20))
                .map(|event| engine.process_worker_event(event));
        }
    }

    #[test]
    fn a_quick_restart_opens_the_conversation_that_was_on_screen() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        write_history(home.path(), B);
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        let args = restart(&mut engine, folder.path(), home.path());
        assert_eq!(
            args[args.len() - 2..],
            ["resume".to_string(), B.to_string()]
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_start_after_dux_restarted_reopens_a_conversation_codex_saved() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let home = codex_home(&[(A, "session-meta-cli.jsonl")]);
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex".into(),
                cli: "codex".into(),
                conversation_id: Some(A.into()),
                used: false,
                continue_once: false,
            })
            .expect("a record no title showed used");
        let args = restart(&mut engine, folder.path(), home.path());
        assert_eq!(
            args[args.len() - 2..],
            ["resume".to_string(), A.to_string()]
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_cut_id_the_end_of_a_launch_could_not_complete_is_looked_for_before_the_next_start() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        assert_eq!(recorded(&engine), (Some(A.to_string()), false));
        // Codex writes B's file as it shuts down, after dux looked.
        write_history(home.path(), B);
        let args = restart(&mut engine, folder.path(), home.path());
        assert_eq!(
            args[args.len() - 2..],
            ["resume".to_string(), B.to_string()]
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_conversation_codex_saved_after_the_look_at_the_end_of_its_launch_is_reopened() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        assert_eq!(recorded(&engine), (Some(A.to_string()), false));
        // Codex writes A's file as it shuts down, after dux looked.
        write_history(home.path(), A);
        let args = restart(&mut engine, folder.path(), home.path());
        assert_eq!(
            args[args.len() - 2..],
            ["resume".to_string(), A.to_string()]
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_conversation_codex_saves_as_it_shuts_down_is_reopened_by_a_start_right_after() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        let saved = home.path().join(format!(
            "sessions/2026/12/15/rollout-2026-12-15T23-50-00-{A}.jsonl"
        ));
        let on_stop = format!(
            "sleep 0.3; cp \"{}\" \"{}\"; exit 0",
            Path::new(FIXTURES).join("session-meta-cli.jsonl").display(),
            saved.display()
        );
        stand_in_stopping_with(&mut engine, folder.path(), &on_stop);
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex".into(),
                cli: "codex".into(),
                conversation_id: Some(A.into()),
                used: false,
                continue_once: false,
            })
            .expect("a record Codex has not saved yet");
        let args = restart(&mut engine, folder.path(), home.path());
        assert!(!args.contains(&"resume".to_string()), "{args:?}");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !engine.providers.contains_key(TabIdRef::new(TAB)) {
            assert!(Instant::now() < deadline, "the stand-in never came up");
            let _ = engine
                .worker_rx
                .recv_timeout(Duration::from_millis(20))
                .map(|event| engine.process_worker_event(event));
        }
        std::fs::remove_file(folder.path().join("record.args")).expect("the first run's record");

        // The tab is closed, and started again at once, while Codex still saves.
        let owner = engine.terminating_owner_for_tab("s1", TabIdRef::new(TAB));
        engine.begin_close_provider(TabIdRef::new(TAB), "feat".into(), Some(owner));
        engine.clear_tab_runtime(TabIdRef::new(TAB));
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.build_tab_launch_request(
            TabId::new(TAB),
            Some(ProviderKind::new("codex")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        request.env.push((
            "CODEX_HOME".into(),
            home.path().to_string_lossy().into_owned(),
        ));
        let reaction = engine.apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        });
        assert!(
            matches!(
                &reaction,
                Ok(EventReaction::DispatchAgentLaunchView(view)) if view.launched
            ),
            "{reaction:?}"
        );
        let record = folder.path().join("record.args");
        let args: Vec<String> = loop {
            if let Ok(text) = std::fs::read_to_string(&record)
                && text.ends_with('\n')
            {
                break text.lines().map(str::to_string).collect();
            }
            assert!(Instant::now() < deadline, "the second start never ran");
            engine.reap_terminating_ptys();
            let _ = engine
                .worker_rx
                .recv_timeout(Duration::from_millis(20))
                .map(|event| engine.process_worker_event(event));
        };
        assert_eq!(
            args[args.len() - 2..],
            ["resume".to_string(), A.to_string()]
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_start_asked_to_be_new_that_waited_for_a_look_starts_new() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        // The cut id the launch left is found by the look the start waits for.
        write_history(home.path(), B);
        let args = start_as(
            &mut engine,
            folder.path(),
            home.path(),
            ConversationStart::Fresh,
        );
        assert!(!args.contains(&"resume".to_string()), "{args:?}");
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    /// What the first launch that comes up says, and whether it reopened.
    fn first_ready(engine: &mut Engine) -> (String, bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = engine.worker_rx.recv_timeout(left).expect("a worker event");
            let ready = match &event {
                WorkerEvent::AgentLaunchReady(data) => match &data.request.kind {
                    crate::worker::AgentLaunchKind::Reconnect { status_message } => Some((
                        status_message.message().to_string(),
                        data.request.plan.start.is_resume(),
                    )),
                    other => panic!("an agent's start: {other:?}"),
                },
                _ => None,
            };
            engine.process_worker_event(event);
            if let Some(ready) = ready {
                return ready;
            }
        }
    }

    #[test]
    fn an_agents_start_that_waited_for_a_look_is_worded_by_the_start_it_made() {
        type Start = fn(&mut Engine) -> AgentLaunchRequest;
        let starts: [(&str, Start); 2] = [
            ("reconnect", |engine| {
                match engine
                    .reconnect_plan("s1", crate::engine::ReconnectMode::Normal, (24, 80))
                    .expect("a plan")
                {
                    crate::engine::ReconnectPlan::Launch { request, .. } => *request,
                    other => panic!("{other:?}"),
                }
            }),
            ("first tab", |engine| {
                let session = engine.session_by_id("s1").cloned().expect("agent");
                engine.agent_start_launch_request(session, (24, 80))
            }),
        ];
        for (name, start) in starts {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            stand_in(&mut engine, folder.path());
            let home = codex_home(&[]);
            engine.config.env.insert(
                "CODEX_HOME".to_string(),
                home.path().to_string_lossy().into_owned(),
            );
            launch(&mut engine, ConversationStart::Fresh, home.path());
            show_title(&mut engine, &unnamed(A));
            show_title(&mut engine, &named(B));
            engine.forget_tracked_launch(TabIdRef::new(TAB));
            settle(&mut engine, settled);
            write_history(home.path(), B);

            let request = start(&mut engine);
            engine
                .apply(crate::engine::Command::DispatchAgentLaunch {
                    request: Box::new(request),
                })
                .expect("dispatched");
            let (said, reopened) = first_ready(&mut engine);
            assert!(reopened, "{name}: the look found the conversation");
            assert!(said.starts_with("Resumed "), "{name}: {said}");
            assert_eq!(
                said.contains("Note: this agent uses codex."),
                name == "reconnect",
                "only a reconnect says which provider the agent uses: {said}"
            );
            engine.clear_tab_runtime(TabIdRef::new(TAB));
        }
    }

    #[test]
    fn what_a_launch_left_completes_no_id_for_another_provider() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        stand_in(&mut engine, folder.path());
        let other = engine.config.providers.commands["codex"].clone();
        engine
            .config
            .providers
            .commands
            .insert("codex-work".to_string(), other);
        engine.know_provider_cli_for_tests("codex-work", crate::known_cli::codex::CLI, "0.177.4");
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &named(B));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, settled);
        write_history(home.path(), B);
        // The other provider's own record in the tab, which Codex never saved.
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex-work".into(),
                cli: "codex".into(),
                conversation_id: Some("01a27d29-0000-7000-8000-000000000000".into()),
                used: false,
                continue_once: false,
            })
            .expect("a record");

        let (_, args) = start_with(
            &mut engine,
            folder.path(),
            home.path(),
            "codex-work",
            ConversationStart::Resume,
        );
        assert!(!args.contains(&"resume".to_string()), "{args:?}");
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn an_older_look_never_writes_over_what_a_newer_launch_recorded() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        write_history(home.path(), A);
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        let older = loop {
            let event = engine
                .worker_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("a worker event");
            if settled(&event) {
                break event;
            }
            engine.process_worker_event(event);
        };
        // A newer launch starts a new conversation, B, and ends while the
        // older look's answer is still on its way.
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(B));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        engine.process_worker_event(older);
        assert_eq!(recorded(&engine).0.as_deref(), Some(B));
        settle(&mut engine, settled);
        assert_eq!(recorded(&engine), (Some(B.to_string()), false));
    }

    #[test]
    fn what_dux_remembers_about_a_tab_goes_with_the_tab_and_its_agent() {
        for agent_goes in [false, true] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let home = codex_home(&[]);
            launch(&mut engine, ConversationStart::Fresh, home.path());
            show_title(&mut engine, &unnamed(A));
            show_title(&mut engine, &named(B));
            engine.forget_tracked_launch(TabIdRef::new(TAB));
            settle(&mut engine, settled);
            assert!(!engine.conversations.codex.left.is_empty(), "B is left");
            // A look the end of the next launch started is still on its way.
            launch(&mut engine, ConversationStart::Fresh, home.path());
            show_title(&mut engine, &named(B));
            if agent_goes {
                engine
                    .finish_delete_session_memory("s1")
                    .expect("the agent was there");
            } else {
                engine.clear_tab_runtime(TabIdRef::new(TAB));
                engine.forget_gone_tab(TabIdRef::new(TAB));
            }
            let codex = &engine.conversations.codex;
            assert!(
                codex.settling.is_empty() && codex.settled.is_empty() && codex.left.is_empty(),
                "agent goes: {agent_goes}: {codex:?}"
            );
            settle(&mut engine, settled);
            let codex = &engine.conversations.codex;
            assert!(
                codex.settling.is_empty() && codex.settled.is_empty() && codex.left.is_empty(),
                "a late look keeps nothing; agent goes: {agent_goes}: {codex:?}"
            );
        }
    }

    #[test]
    fn a_waiting_start_is_decided_again_as_it_was_asked() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &named(B));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.build_tab_launch_request(
            TabId::new(TAB),
            Some(ProviderKind::new("codex")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        // A start that must continue, as the adoption of a working copy asks.
        request.plan.asked = (ConversationStart::Resume, ResumeStart::Required);
        assert!(matches!(
            engine.prepare_conversation(Box::new(request)),
            super::super::Prepared::Parked
        ));
        assert_eq!(
            engine.conversations.parked[0].plan.awaiting,
            Some((ConversationStart::Resume, ResumeStart::Required))
        );
        engine.clear_tab_runtime(TabIdRef::new(TAB));
    }

    #[test]
    fn a_start_with_no_id_to_check_waits_for_the_look_at_the_end_of_a_launch() {
        for continue_once in [false, true] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            stand_in(&mut engine, folder.path());
            let home = codex_home(&[]);
            launch(&mut engine, ConversationStart::Fresh, home.path());
            show_title(&mut engine, &named(B));
            write_history(home.path(), B);
            engine.forget_tracked_launch(TabIdRef::new(TAB));
            assert!(engine.codex_settling(TabIdRef::new(TAB)));
            if continue_once {
                engine
                    .session_store
                    .put_tab_conversation(&TabConversation {
                        tab_id: TAB.into(),
                        provider: "codex".into(),
                        cli: "codex".into(),
                        conversation_id: None,
                        used: false,
                        continue_once: true,
                    })
                    .expect("a record that continues once");
            }
            let args = restart(&mut engine, folder.path(), home.path());
            assert_eq!(
                args[args.len() - 2..],
                ["resume".to_string(), B.to_string()],
                "continue once: {continue_once}"
            );
            engine.clear_tab_runtime(TabIdRef::new(TAB));
        }
    }

    #[test]
    fn a_tab_never_waits_for_a_look_that_could_not_start() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[(A, "session-meta-cli.jsonl")]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &named(B));
        engine.force_worker_spawn_failure = true;
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        assert!(!engine.codex_settling(TabIdRef::new(TAB)));

        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex".into(),
                cli: "codex".into(),
                conversation_id: Some(A.into()),
                used: false,
                continue_once: false,
            })
            .expect("a record no title showed used");
        let session = engine.session_by_id("s1").cloned().expect("agent");
        let mut request = engine.build_tab_launch_request(
            TabId::new(TAB),
            Some(ProviderKind::new("codex")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        request.env.push((
            "CODEX_HOME".into(),
            home.path().to_string_lossy().into_owned(),
        ));
        engine.force_worker_spawn_failure = true;
        let super::super::Prepared::Go(request) = engine.prepare_conversation(Box::new(request))
        else {
            panic!("the start goes ahead with what dux knows")
        };
        assert_eq!(
            request.plan.start,
            TabStart::New(Some(ConversationId::parse(A).expect("an id")))
        );
        assert!(!engine.codex_settling(TabIdRef::new(TAB)));
    }

    #[test]
    fn an_older_look_answering_first_neither_frees_the_start_nor_loses_the_newer_answer() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        // A second launch, which a title showed on B, ends while the first
        // launch's look still runs.
        launch(&mut engine, ConversationStart::Fresh, home.path());
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex".into(),
                cli: "codex".into(),
                conversation_id: Some(B.into()),
                used: false,
                continue_once: false,
            })
            .expect("the record the title left");
        write_history(home.path(), B);
        engine.forget_tracked_launch(TabIdRef::new(TAB));

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut looks = Vec::new();
        while looks.len() < 2 {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = engine.worker_rx.recv_timeout(left).expect("a worker event");
            if let WorkerEvent::CodexSettled { look, .. } = &event {
                looks.push((*look, event));
            } else {
                engine.process_worker_event(event);
            }
        }
        looks.sort_by_key(|(look, _)| *look);
        let mut looks = looks.into_iter().map(|(_, event)| event);
        engine.process_worker_event(looks.next().expect("the older look"));
        assert!(
            engine.codex_settling(TabIdRef::new(TAB)),
            "the start waits for the newer look"
        );
        engine.process_worker_event(looks.next().expect("the newer look"));
        assert!(!engine.codex_settling(TabIdRef::new(TAB)));
        assert_eq!(recorded(&engine), (Some(B.to_string()), true));
    }

    /// A program in the tab that sends a notification, once its passthrough holds it.
    fn notifying(engine: &mut Engine, folder: &Path) {
        let client = crate::pty::PtyClient::spawn_with_env_opts(
            "/bin/sh",
            &[
                "-c".to_string(),
                "printf '\\033]9;hi\\007X'; exec cat".to_string(),
            ],
            folder,
            5,
            40,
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
        .expect("spawn");
        let deadline = Instant::now() + Duration::from_secs(10);
        while client.passthrough_pending() == 0 {
            assert!(Instant::now() < deadline, "no notification");
            std::thread::sleep(Duration::from_millis(5));
        }
        engine.providers.insert(TabId::new(TAB), client);
    }

    #[test]
    fn a_notification_codex_sends_only_for_dux_is_passed_on_only_while_nobody_is_at_the_tab() {
        let folder = tempfile::tempdir().expect("folder");
        for (dux_asked, at_tab, passed_on) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
        ] {
            let (mut engine, _tmp) = codex_engine(folder.path());
            engine.config.capabilities.passthrough = true;
            let home = tempfile::tempdir().expect("home");
            let mut request = launch(&mut engine, ConversationStart::Fresh, home.path());
            if dux_asked {
                request.plan.args.extend([
                    "-c".to_string(),
                    r#"tui.notification_condition="always""#.to_string(),
                ]);
            }
            engine.tracked_launch_ready(&mut request);
            notifying(&mut engine, folder.path());
            if at_tab {
                engine.note_agent_viewed(TAB);
            }
            let out = engine.take_host_passthrough(None, crate::engine::PassthroughWrap::Plain);
            assert_eq!(
                out.windows(4).any(|w| w == b"]9;h"),
                passed_on,
                "dux asked: {dux_asked}, at the tab: {at_tab}"
            );
            if let Some(client) = engine.providers.remove(TabIdRef::new(TAB)) {
                client.terminate();
            }
        }
    }

    /// A launch that passed the hook, with Codex's `config.toml` from `fixture`.
    fn launch_with_hook(engine: &mut Engine, home: &Path, fixture: Option<&str>) {
        if let Some(fixture) = fixture {
            std::fs::copy(Path::new(FIXTURES).join(fixture), home.join("config.toml"))
                .expect("copy");
        }
        let mut request = launch(engine, ConversationStart::Fresh, home);
        request.plan.args.splice(
            0..0,
            [
                "-c".to_string(),
                codex::hook_definition(Path::new("/h/.config/dux/reporters/report")).expect("text"),
            ],
        );
        engine.tracked_launch_ready(&mut request);
    }

    fn told_declined(engine: &Engine) -> bool {
        engine
            .unsaid_notices()
            .iter()
            .any(|status| status.message.contains("You declined dux's hook in Codex"))
    }

    #[test]
    fn a_declined_hook_turns_approval_hook_off_once_and_an_approved_one_leaves_it() {
        for (fixture, approved) in [
            ("config-approved.toml", true),
            ("config-declined.toml", false),
        ] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let home = codex_home(&[(A, "session-meta-cli.jsonl")]);
            launch_with_hook(&mut engine, home.path(), Some(fixture));
            let reaction = show_title(&mut engine, &unnamed(A));
            assert_eq!(
                engine.config.providers.commands["codex"].approves_hook(),
                approved,
                "{fixture}"
            );
            assert_eq!(
                matches!(reaction, EventReaction::SettingsChanged),
                !approved,
                "an open browser learns of the change: {fixture}"
            );
            assert_eq!(told_declined(&engine), !approved, "{fixture}");
            // A later title asks no more.
            engine
                .config
                .providers
                .commands
                .get_mut("codex")
                .expect("codex")
                .approval_hook = Some(true);
            show_title(&mut engine, &named(A));
            assert!(engine.config.providers.commands["codex"].approves_hook());
        }
    }

    #[test]
    fn a_new_conversations_decline_is_learned_once_codex_saved_it() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch_with_hook(&mut engine, home.path(), Some("config-declined.toml"));
        show_title(&mut engine, &unnamed(A));
        assert!(
            engine.config.providers.commands["codex"].approves_hook(),
            "no history file yet, so the file may not be this launch's"
        );
        write_history(home.path(), A);
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        let reaction = settle(&mut engine, settled);
        assert!(!engine.config.providers.commands["codex"].approves_hook());
        assert!(told_declined(&engine));
        let mut reactions = vec![reaction];
        let mut changed = false;
        while let Some(reaction) = reactions.pop() {
            match reaction {
                EventReaction::Multi(more) => reactions.extend(more),
                EventReaction::SettingsChanged => changed = true,
                _ => {}
            }
        }
        assert!(changed, "an open browser learns of the change");
    }

    #[test]
    fn nothing_is_taken_for_a_decline_that_dux_cannot_see() {
        // No config file; a config file but a conversation kept elsewhere, as
        // under a wrapper with its own CODEX_HOME; a hook that reported; and
        // Codex's hooks feature off, also by the profile `-p` names, or its
        // trust bypassed, so it never asked.
        for case in [
            "no file",
            "elsewhere",
            "reported",
            "disabled by argument",
            "disabled by -c",
            "disabled in config",
            "disabled by the profile",
            "trust bypassed",
        ] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let files: &[(&str, &str)] = if case == "elsewhere" {
                &[]
            } else {
                &[(A, "session-meta-cli.jsonl")]
            };
            let home = codex_home(files);
            let fixture = (case != "no file").then_some("config-declined.toml");
            let person: &[&str] = match case {
                "disabled by argument" => &["--disable", "hooks"],
                "disabled by -c" => &["-c", "features.hooks=false"],
                "trust bypassed" => &["--dangerously-bypass-hook-trust"],
                "disabled by the profile" => &["-p", "work"],
                _ => &[],
            };
            engine
                .config
                .providers
                .commands
                .get_mut("codex")
                .expect("codex")
                .args = person.iter().map(|arg| (*arg).to_string()).collect();
            launch_with_hook(&mut engine, home.path(), fixture);
            if case == "disabled in config" {
                let config = home.path().join("config.toml");
                let mut text = std::fs::read_to_string(&config).expect("read");
                text.push_str("\n[features]\nhooks = false\n");
                std::fs::write(&config, text).expect("write");
            }
            if case == "disabled by the profile" {
                std::fs::write(
                    home.path().join("work.config.toml"),
                    "[features]\nhooks = false\n",
                )
                .expect("write");
            }
            if case == "reported" {
                hook(&mut engine, A, 100);
            }
            show_title(&mut engine, &unnamed(A));
            engine.forget_tracked_launch(TabIdRef::new(TAB));
            if engine.codex_settling(TabIdRef::new(TAB)) {
                settle(&mut engine, settled);
            }
            assert!(
                engine.config.providers.commands["codex"].approves_hook(),
                "{case}"
            );
            assert!(!told_declined(&engine), "{case}");
        }
    }

    #[test]
    fn codex_launch_lines_put_duxs_arguments_before_resume() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        let base = [
            "--no-daemon",
            "-c",
            "check_for_update_on_startup=false",
            "-c",
            r#"tui.terminal_title=["thread-id","thread-title"]"#,
        ];
        let config = engine.config.providers.commands["codex"].clone();
        let line = |tail: &[&str]| {
            let mut line = config.args.clone();
            line.extend(base.iter().chain(tail).map(|arg| (*arg).to_string()));
            line
        };
        let request = launch(&mut engine, ConversationStart::Fresh, home.path());
        assert_eq!(request.plan.launch_args(&config), line(&[]));
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        engine.record_tab_conversation_for_tests(TAB, "codex", A);
        let request = launch(&mut engine, ConversationStart::Resume, home.path());
        assert_eq!(request.plan.launch_args(&config), line(&["resume", A]));

        engine.forget_tracked_launch(TabIdRef::new(TAB));
        engine
            .session_store
            .put_tab_conversation(&TabConversation {
                tab_id: TAB.into(),
                provider: "codex".into(),
                cli: "codex".into(),
                conversation_id: None,
                used: false,
                continue_once: true,
            })
            .expect("an agent from before");
        let request = launch(&mut engine, ConversationStart::Resume, home.path());
        assert_eq!(
            request.plan.start,
            crate::conversation::TabStart::ContinueOnce
        );
        assert_eq!(
            request.plan.launch_args(&config),
            line(&["resume", "--last"]),
            "continuing once is followed like any other start"
        );
    }

    #[test]
    fn only_codex_adds_its_own_arguments_to_continuing_once() {
        let (engine, _tmp) = crate::engine::test_support::test_engine();
        for cli in [
            crate::known_cli::claude::CLI,
            crate::known_cli::opencode::CLI,
            crate::known_cli::copilot::CLI,
            crate::known_cli::grok::CLI,
            crate::known_cli::agy::CLI,
        ] {
            let mut config = engine.config.providers.commands["copilot"].clone();
            config.args = vec!["--mine".to_string()];
            config.resume_args = Some(vec!["--continue".to_string()]);
            assert_eq!(
                super::super::plan_for(cli, crate::conversation::TabStart::ContinueOnce, 1)
                    .launch_args(&config),
                ["--mine", "--continue"],
                "{cli:?}"
            );
        }
    }
}
