//! Following a Codex tab's conversation by its window title, and answering the
//! person's choice about dux's hook. The title is read from the terminal; what
//! it means is learned from Codex's files on a worker, and applied here as a
//! report read from output, which the hook's reports override. What a launch
//! leaves unlearned when it ends is looked for once more, and the tab's next
//! start waits for that look.

use std::collections::HashSet;

use crate::conversation::codex::{self, Settled, TitleOutcome};
use crate::conversation::{ConversationId, KnownCli, Report, ReportEvent, ReportOrigin, TabStart};
use crate::engine::{EventReaction, ResumeStart};
use crate::ids::{TabId, TabIdRef};
use crate::model::ConversationStart;
use crate::storage::TabConversation;
use crate::worker::{AgentLaunchRequest, WorkerEvent};

use super::super::Engine;
use super::super::spawn_worker::BackgroundWorkerSpec;
use super::{ReportRejection, SaidMark};

/// What dux is still learning from Codex's files about tabs whose launch ended.
#[derive(Debug, Default)]
pub(super) struct CodexTabs {
    /// Tabs whose files a worker is reading; their next start waits.
    settling: HashSet<TabId>,
    /// Tabs whose files were read since their last start, so the next start
    /// need not read them again.
    settled: HashSet<TabId>,
}

impl Engine {
    /// What dux keeps about the titles of a new Codex launch of `request`.
    pub(super) fn codex_follow_for(request: &AgentLaunchRequest) -> codex::TitleFollow {
        // A new agent's launch is begun after its worker ran, so its arguments
        // already say whether it passed the hook.
        let mut follow = codex::TitleFollow {
            codex_home: Self::codex_home_for(request),
            approval_unchecked: codex::passes_hook(&request.plan.args),
            ..codex::TitleFollow::default()
        };
        if let TabStart::Reopen(id) = &request.plan.start {
            follow.saw(id);
        }
        follow
    }

    /// Where the Codex of `request` keeps its files.
    fn codex_home_for(request: &AgentLaunchRequest) -> Option<std::path::PathBuf> {
        let inherited = if request.agent_environment.allows("CODEX_HOME") {
            std::env::var_os("CODEX_HOME")
        } else {
            None
        };
        codex::codex_home(&request.env, inherited)
    }

    /// The launch of `request` started: whether it passed Codex the hook is known
    /// only now, because the launch worker decides it.
    pub(crate) fn tracked_launch_ready(&mut self, request: &AgentLaunchRequest) {
        let Some(launch) = self
            .conversations
            .launches
            .get_mut(&request.tab_id)
            .filter(|launch| launch.launch_id == request.plan.launch_id)
        else {
            return;
        };
        if let Some(follow) = launch.codex.as_mut() {
            follow.approval_unchecked = codex::passes_hook(&request.plan.args);
        }
    }

    /// A Codex title arrived in `tab_id`: read what it shows on a worker. A
    /// repeat is read again while a cut id is pending, since Codex may have
    /// written its file since.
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
        let at_ms = now_ms();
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
                        codex::approval_answer(home, id)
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

    /// Whether the next start of `tab_id` waits for a look at Codex's files.
    pub(super) fn codex_settling(&self, tab_id: &TabIdRef) -> bool {
        self.conversations.codex.settling.contains(tab_id)
    }

    /// A Codex launch in `tab_id` ended: look once more, now that Codex has
    /// written its files, for a cut id still pending, for a history file that
    /// shows the recorded conversation holds a message, and for the person's
    /// answer about the hook. The tab's next start waits for the look.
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
            .filter(|row| row.cli == KnownCli::Codex.as_str() && !row.used)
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
        };
        self.look_at_codex_files(tab_id, provider, unsettled);
    }

    /// Hold back a start of `request` that reads the tab's Codex record while
    /// Codex's files may still change it: while a look from the tab's last
    /// launch runs, and, for a record not known to hold a message, until its
    /// history file has been looked for once. Answers whether the start waits;
    /// it is then decided again once the look is done.
    pub(super) fn codex_start_waits(&mut self, request: &mut AgentLaunchRequest) -> bool {
        let tab_id = request.tab_id.clone();
        let settled = self.conversations.codex.settled.remove(&tab_id);
        if request.plan.cli != Some(KnownCli::Codex) {
            return false;
        }
        let unused = match &request.plan.start {
            TabStart::New(Some(id)) => Some(id.clone()),
            TabStart::Reopen(_) => None,
            TabStart::New(None)
            | TabStart::ContinueOnce
            | TabStart::AsToday(_)
            | TabStart::Blocked(_) => return false,
        };
        if !self.codex_settling(&tab_id) {
            let Some(unused) = unused.filter(|_| !settled) else {
                return false;
            };
            let unsettled = codex::Unsettled {
                codex_home: Self::codex_home_for(request),
                unused: Some(unused),
                ..codex::Unsettled::default()
            };
            self.look_at_codex_files(&tab_id, request.provider.as_str(), unsettled);
        }
        // A record is reopened, or started new, only from a resume the agent
        // was eligible for.
        request.plan.awaiting_cli = Some((ConversationStart::Resume, ResumeStart::Eligible));
        true
    }

    /// Read Codex's files for `unsettled` on a worker, holding the tab's next
    /// start until the answer is applied.
    fn look_at_codex_files(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        unsettled: codex::Unsettled,
    ) {
        if unsettled.is_empty() {
            return;
        }
        self.conversations.codex.settling.insert(tab_id.to_owned());
        let panic_tab = tab_id.to_owned();
        let panic_provider = provider.to_string();
        let tab_id = tab_id.to_owned();
        let provider = provider.to_string();
        let _spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "codex-settle".into(),
                in_flight_key: None,
                panic_event: Some(Box::new(move |_| WorkerEvent::CodexSettled {
                    tab_id: panic_tab,
                    provider: panic_provider,
                    settled: Settled::default(),
                })),
            },
            move |tx| {
                let settled = codex::settle(&unsettled);
                let _ = tx.send(WorkerEvent::CodexSettled {
                    tab_id,
                    provider,
                    settled,
                });
            },
        );
    }

    /// What Codex's files said about tab `tab_id` after its launch ended: the
    /// tab keeps the conversation found to hold a message, a decline stops
    /// the hook, and the starts that waited go ahead.
    pub(crate) fn process_codex_settled(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        settled: Settled,
    ) -> EventReaction {
        self.conversations.codex.settling.remove(tab_id);
        self.conversations.codex.settled.insert(tab_id.to_owned());
        let mut reactions = Vec::new();
        if settled.approved == Some(false) {
            reactions.push(self.stop_offering_codex_hook(provider));
        }
        if let Some(id) = settled.used
            && !self.conversations.launches.contains_key(tab_id)
        {
            self.keep_used_codex_conversation(tab_id, provider, &id);
        }
        reactions.extend(self.dispatch_parked_launches());
        reactions.retain(|reaction| !matches!(reaction, EventReaction::Nothing));
        match reactions.len() {
            0 => EventReaction::Nothing,
            1 => reactions.remove(0),
            _ => EventReaction::Multi(reactions),
        }
    }

    /// Record that tab `tab_id` keeps Codex conversation `id`, which holds a
    /// message.
    fn keep_used_codex_conversation(&self, tab_id: &TabIdRef, provider: &str, id: &ConversationId) {
        let Ok(Some(row)) = self
            .session_store
            .tab_conversation(tab_id.as_str(), provider)
        else {
            return;
        };
        if row.cli != KnownCli::Codex.as_str() {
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

    /// The person declined dux's hook in Codex: stop passing it for `provider`,
    /// write that to its block, and say so once. Every surface learns that the
    /// setting changed.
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

    /// A report from Codex's hook: the hook ran, so the person approved it, the
    /// conversation it names is one this launch has seen, and no cut id is
    /// pending any more.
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

/// Now, in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::conversation::report::{SocketEvent, SocketReport};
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
        engine.know_provider_cli_for_tests("codex", KnownCli::Codex, "0.177.4");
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
            .filter(|title| crate::conversation::codex::is_title(title.as_bytes()))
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

    /// A stand-in for Codex, run by `sh`, which writes the arguments of each
    /// run to `record.args` in `dir` and then waits to be stopped.
    fn stand_in(engine: &mut Engine, dir: &Path) {
        let record = dir.join("record.args");
        let script = format!(
            "for word in \"$@\"; do printf '%s\\n' \"$word\"; done > '{}'\nsleep 30\n",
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
        engine.know_provider_cli_for_tests("codex", KnownCli::Codex, "0.177.4");
    }

    /// Start the agent's first tab, resuming, as a restart does: the launch is
    /// held for a look at Codex's files, then goes. Answers the arguments the
    /// stand-in got.
    fn restart(engine: &mut Engine, dir: &Path, codex_home: &Path) -> Vec<String> {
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
            codex_home.to_string_lossy().into_owned(),
        ));
        assert!(
            matches!(
                engine.prepare_conversation(Box::new(request)),
                super::super::Prepared::Parked
            ),
            "the start waits for the look"
        );
        settle(engine, settled);
        let record = dir.join("record.args");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(text) = std::fs::read_to_string(&record)
                && text.ends_with('\n')
            {
                return text.lines().map(str::to_string).collect();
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
        engine.tracked_launch_ready(&request);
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
        settle(&mut engine, settled);
        assert!(!engine.config.providers.commands["codex"].approves_hook());
        assert!(told_declined(&engine));
    }

    #[test]
    fn nothing_is_taken_for_a_decline_that_dux_cannot_see() {
        // No config file; a config file but a conversation kept elsewhere, as
        // under a wrapper with its own CODEX_HOME; and a hook that reported.
        for case in ["no file", "elsewhere", "reported"] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let files: &[(&str, &str)] = if case == "elsewhere" {
                &[]
            } else {
                &[(A, "session-meta-cli.jsonl")]
            };
            let home = codex_home(files);
            let fixture = (case != "no file").then_some("config-declined.toml");
            launch_with_hook(&mut engine, home.path(), fixture);
            if case == "reported" {
                hook(&mut engine, A, 100);
            }
            show_title(&mut engine, &named(A));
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
            KnownCli::Claude,
            KnownCli::OpenCode,
            KnownCli::Copilot,
            KnownCli::Grok,
            KnownCli::Agy,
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
