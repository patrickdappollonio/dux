//! Following a Codex tab's conversation by its window title, and answering the
//! person's choice about dux's hook. The title is read from the terminal; what
//! it means is learned from Codex's files on a worker, and applied here as a
//! report read from output, which the hook's reports override.

use crate::conversation::codex::{self, TitleOutcome, TitleShows};
use crate::conversation::{ConversationId, KnownCli, Report, ReportEvent, ReportOrigin};
use crate::ids::TabIdRef;
use crate::storage::TabConversation;
use crate::worker::{AgentLaunchRequest, WorkerEvent};

use super::super::Engine;
use super::super::spawn_worker::BackgroundWorkerSpec;
use super::{ReportRejection, SaidMark};

impl Engine {
    /// What dux keeps about the titles of a new Codex launch of `request`.
    pub(super) fn codex_follow_for(request: &AgentLaunchRequest) -> codex::TitleFollow {
        let inherited = if request.agent_environment.allows("CODEX_HOME") {
            std::env::var_os("CODEX_HOME")
        } else {
            None
        };
        // A new agent's launch is begun after its worker ran, so its arguments
        // already say whether it passed the hook.
        let mut follow = codex::TitleFollow {
            codex_home: codex::codex_home(&request.env, inherited),
            approval_unchecked: codex::passes_hook(&request.plan.args),
            ..codex::TitleFollow::default()
        };
        if let crate::conversation::TabStart::Reopen(id) = &request.plan.start {
            follow.saw(id);
        }
        follow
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

    /// A Codex title arrived in `tab_id`: read what it shows on a worker.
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
        if follow.last_title.as_deref() == Some(text) {
            return Err(ReportRejection::Repeat);
        }
        follow.last_title = Some(text.to_vec());
        follow.asked += 1;
        let seq = follow.asked;
        let check_approval = std::mem::take(&mut follow.approval_unchecked);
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
                let approved = codex_home
                    .as_deref()
                    .filter(|_| check_approval)
                    .and_then(codex::hook_approved);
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
    ) {
        let Some(launch) = self
            .conversations
            .launches
            .get(tab_id)
            .filter(|launch| launch.launch_id == launch_id)
        else {
            return;
        };
        let provider = launch.provider.clone();
        let Some(applied) = launch.codex.as_ref().map(|follow| follow.applied) else {
            return;
        };
        if approved == Some(false) {
            self.stop_offering_codex_hook(&provider);
        }
        if seq <= applied {
            return;
        }
        let Some(follow) = self
            .conversations
            .launches
            .get_mut(tab_id)
            .and_then(|launch| launch.codex.as_mut())
        else {
            return;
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
    }

    /// A Codex launch in `tab_id` ends with a cut id still pending: look for it
    /// once more, now that Codex has written its files.
    pub(super) fn look_for_pending_codex_id(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        follow: codex::TitleFollow,
    ) {
        let Some(prefix) = follow.pending else {
            return;
        };
        let tab_id = tab_id.to_owned();
        let provider = provider.to_string();
        let _spawned = self.spawn_background_worker(
            BackgroundWorkerSpec {
                label: "codex-pending".into(),
                in_flight_key: None,
                panic_event: None,
            },
            move |tx| {
                let outcome = codex::look_up_title(
                    &TitleShows::Named(prefix),
                    &follow.seen,
                    follow.codex_home.as_deref(),
                );
                let _ = tx.send(WorkerEvent::CodexPendingRead {
                    tab_id,
                    provider,
                    outcome,
                });
            },
        );
    }

    /// The cut id a Codex launch left pending was found after it ended: the tab
    /// keeps that conversation, unless a new launch already runs in it.
    pub(crate) fn process_codex_pending_read(
        &mut self,
        tab_id: &TabIdRef,
        provider: &str,
        outcome: TitleOutcome,
    ) {
        let TitleOutcome::Showing { id, .. } = outcome else {
            return;
        };
        if self.conversations.launches.contains_key(tab_id) {
            return;
        }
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
    /// write that to its block, and say so once.
    fn stop_offering_codex_hook(&mut self, provider: &str) {
        let Some(entry) = self.config.providers.commands.get_mut(provider) else {
            return;
        };
        if !entry.approves_hook() {
            return;
        }
        entry.approval_hook = Some(false);
        self.config_writer.save_lazy(self.config.clone());
        crate::logger::info(&format!(
            "Codex's hook for provider {provider} was not approved, so dux wrote \
             approval_hook = false to its block"
        ));
        let sentence = crate::prose::Prose::new()
            .text("Codex did not approve dux's hook for ")
            .name(provider)
            .text(", so its tabs follow their conversation by the window title alone and Codex does not ask again; dux wrote ")
            .name("approval_hook = false")
            .text(" to its block in ")
            .name("config.toml")
            .text(". Set it to ")
            .name("true")
            .text(" to be asked again.");
        self.say_once(
            &format!("codex_hook_declined:{provider}"),
            SaidMark::Elsewhere,
            sentence,
        );
    }

    /// A report from Codex's hook: the conversation it names is one this launch
    /// has seen, and no cut id is pending any more.
    pub(super) fn codex_feature_report(&mut self, tab_id: &TabIdRef, id: &ConversationId) {
        if let Some(follow) = self
            .conversations
            .launches
            .get_mut(tab_id)
            .and_then(|launch| launch.codex.as_mut())
        {
            follow.saw(id);
            follow.pending = None;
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

    /// Handle worker events until one `kind` has been handled.
    fn settle(engine: &mut Engine, kind: fn(&WorkerEvent) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = engine.worker_rx.recv_timeout(left).expect("a worker event");
            let wanted = kind(&event);
            let _ = engine.process_worker_event(event);
            if wanted {
                return;
            }
        }
    }

    /// The tab's terminal shows `title`, and dux reads it.
    fn show_title(engine: &mut Engine, title: &str) {
        engine
            .accept_terminal_report(TabIdRef::new(TAB), title.as_bytes(), Some(1), &|_| None)
            .expect("a title dux reads");
        settle(engine, |event| {
            matches!(event, WorkerEvent::CodexTitleRead { .. })
        });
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

    #[test]
    fn a_cut_id_left_pending_is_found_when_the_launch_ends() {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = codex_engine(folder.path());
        let home = codex_home(&[]);
        launch(&mut engine, ConversationStart::Fresh, home.path());
        show_title(&mut engine, &unnamed(A));
        show_title(&mut engine, &format!("{}... | Reply ok", &B[..29]));
        assert_eq!(recorded(&engine).0.as_deref(), Some(A), "B is pending");

        std::fs::copy(
            Path::new(FIXTURES).join("session-meta-cli.jsonl"),
            home.path().join(format!(
                "sessions/2026/12/15/rollout-2026-12-15T23-50-00-{B}.jsonl"
            )),
        )
        .expect("Codex writes B's file");
        engine.forget_tracked_launch(TabIdRef::new(TAB));
        settle(&mut engine, |event| {
            matches!(event, WorkerEvent::CodexPendingRead { .. })
        });
        assert_eq!(recorded(&engine), (Some(B.to_string()), true));
    }

    #[test]
    fn a_declined_hook_turns_approval_hook_off_once_and_an_approved_one_leaves_it() {
        for (fixture, approved) in [
            ("config-approved.toml", true),
            ("config-declined.toml", false),
        ] {
            let folder = tempfile::tempdir().expect("folder");
            let (mut engine, _tmp) = codex_engine(folder.path());
            let home = codex_home(&[]);
            std::fs::copy(
                Path::new(FIXTURES).join(fixture),
                home.path().join("config.toml"),
            )
            .expect("copy");
            let mut request = launch(&mut engine, ConversationStart::Fresh, home.path());
            request.plan.args.splice(
                0..0,
                [
                    "-c".to_string(),
                    codex::hook_definition(Path::new("/h/.config/dux/reporters/report"))
                        .expect("text"),
                ],
            );
            engine.tracked_launch_ready(&request);
            show_title(&mut engine, &unnamed(A));
            assert_eq!(
                engine.config.providers.commands["codex"].approves_hook(),
                approved,
                "{fixture}"
            );
            let told = engine
                .unsaid_notices()
                .iter()
                .any(|status| status.message.contains("approval_hook = false"));
            assert_eq!(told, !approved, "{fixture}");
            // A later title asks no more.
            engine
                .config
                .providers
                .commands
                .get_mut("codex")
                .expect("codex")
                .approval_hook = Some(true);
            show_title(&mut engine, &unnamed(B));
            assert!(engine.config.providers.commands["codex"].approves_hook());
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
}
