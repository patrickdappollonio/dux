//! A Grok tab's conversation follows Grok's list of open conversations and its
//! hook: only rows and hooks of the tab's own Grok move the record, the newer
//! report wins, and a reopen whose first report names another conversation
//! is stopped unless somebody typed.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::conversation::report::{SocketEvent, SocketReport};
use crate::conversation::{ConversationId, MissingWording, TabStart};
use crate::engine::Engine;
use crate::engine::conversations::ReportRejection;
use crate::engine::test_support::{sample_project, sample_session, test_engine};
use crate::ids::{TabId, TabIdRef};
use crate::known_cli::grok::{ListSnapshot, ListWatch, list_rows};
use crate::model::{ConversationStart, ProviderKind};
use crate::pty::PtyClient;
use crate::tab_verdict::TabRunEnding;

const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
const TAB: &str = "s1-slot";
const FIXTURE: &str = include_str!("../../tests/fixtures/grok_conversations.json");

/// The Grok process of the recorded list.
const RECORDED_PID: &str = "3639298";

const A: &str = "340b226b-beab-4272-abf1-0ce84f87b204";
const B: &str = "c214f386-ffac-4f82-aa13-25fa7a315944";
const C: &str = "b34077c0-54d2-4340-a5cb-4d0ffb20e2f6";
const OTHER: &str = "5d54b0df-16bd-4222-b934-d42c6f9ddbdf";

/// An engine whose `grok` provider dux knows as Grok 2.0.21, with agent `s1`
/// in `folder` on it.
fn grok_engine(folder: &Path) -> (Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    let provider = engine
        .config
        .providers
        .commands
        .get_mut("grok")
        .expect("a grok provider");
    provider.command = "grok".to_string();
    provider.args = Vec::new();
    engine.know_provider_cli_for_tests("grok", crate::known_cli::grok::CLI, "2.0.21");
    engine
        .projects
        .push(sample_project("p1", folder.to_string_lossy().as_ref()));
    let mut session = sample_session("s1", "p1", "feat");
    session.provider = ProviderKind::new("grok");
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

fn record(engine: &Engine, id: &str) {
    engine
        .session_store
        .put_tab_conversation(&crate::storage::TabConversation {
            tab_id: TAB.to_string(),
            provider: "grok".to_string(),
            cli: "grok".to_string(),
            conversation_id: Some(id.to_string()),
            used: true,
            continue_once: false,
        })
        .expect("record");
}

fn recorded_id(engine: &Engine) -> Option<String> {
    engine
        .session_store
        .tab_conversation(TAB, "grok")
        .expect("read")
        .and_then(|row| row.conversation_id)
}

/// A running tab: its launch begun as its dispatch begins it, with the test
/// secret, a process in place of Grok, and a list the test offers. Answers
/// the start, the list and the process's id.
fn running_tab(engine: &mut Engine, folder: &Path) -> (TabStart, ListWatch, u32) {
    let session = engine.session_by_id("s1").cloned().expect("agent");
    let request = engine.build_tab_launch_request(
        TabId::new(TAB),
        Some(ProviderKind::new("grok")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    assert!(
        engine.begin_tracked_launch(&request).is_none(),
        "not blocked"
    );
    engine.set_launch_secret_for_tests(TAB, SECRET);
    let list = engine.follow_list_for_tests(TAB);
    let client = PtyClient::spawn_with_env_opts(
        "sh",
        &[
            "-c".to_string(),
            "echo 'No session found with ID: 99'; sleep 10".to_string(),
        ],
        folder,
        24,
        80,
        100,
        crate::pty::PtySpawnOptions {
            agent_environment: None,
            env: &[],
            track_agent_signals: true,
            conversation_reports_of: Some(crate::known_cli::grok::CLI),
            answers_status_question: true,
            identity: &crate::term_identity::TerminalIdentity::default(),
        },
    )
    .expect("spawn sh");
    let pid = client.child_process_id().expect("a process");
    engine.providers.insert(TabId::new(TAB), client);
    (request.plan.start, list, pid)
}

fn stop(engine: &mut Engine) {
    if let Some(client) = engine.providers.remove(TabIdRef::new(TAB)) {
        client.terminate();
    }
}

/// A list whose rows are `rows`, each a conversation and its process.
fn list(rows: &[(&str, u32)], mtime_ms: u64) -> ListSnapshot {
    let text = serde_json::Value::Array(
        rows.iter()
            .map(|(id, pid)| serde_json::json!({ "session_id": id, "pid": pid }))
            .collect(),
    )
    .to_string();
    ListSnapshot {
        rows: list_rows(&text).expect("rows"),
        mtime_ms,
    }
}

/// The hook's report of `id` at `time_ms`, as the helper posts it.
fn hook(id: &str, time_ms: u64) -> SocketReport {
    SocketReport {
        token: SECRET.to_string(),
        cli: "grok".to_string(),
        event: SocketEvent::Used,
        id: Some(id.to_string()),
        time_ms,
        transcript_path: None,
        status: None,
    }
}

/// Offer `snapshot` and take it as the engine's tick does.
fn offer(engine: &mut Engine, watch: &ListWatch, snapshot: ListSnapshot) {
    watch.offer(snapshot);
    engine.poll_conversation_reports();
}

#[test]
fn the_recorded_list_and_a_hook_move_the_record_through_new_a_return_fork_resume_and_exit() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (start, watch, pid) = running_tab(&mut engine, folder.path());
    let TabStart::New(Some(chosen)) = start else {
        panic!("a new conversation under a chosen id: {start:?}");
    };
    assert_eq!(recorded_id(&engine).as_deref(), Some(chosen.as_str()));
    let fixture: serde_json::Value = serde_json::from_str(FIXTURE).expect("the fixture");
    let steps: Vec<(String, ListSnapshot)> = fixture["list"]
        .as_array()
        .expect("steps")
        .iter()
        .map(|step| {
            let text = step["text"]
                .as_str()
                .expect("text")
                .replace(RECORDED_PID, &pid.to_string());
            let snapshot = ListSnapshot {
                rows: list_rows(&text).expect("rows"),
                mtime_ms: step["mtime_ms"].as_u64().expect("a time"),
            };
            (step["step"].as_str().expect("a name").to_string(), snapshot)
        })
        .collect();
    let mut steps = steps.into_iter();
    let mut take = |engine: &mut Engine, expected: &str| {
        let (step, snapshot) = steps.next().expect("a step");
        offer(engine, &watch, snapshot);
        assert_eq!(recorded_id(engine).as_deref(), Some(expected), "{step}");
    };
    take(&mut engine, chosen.as_str());
    take(&mut engine, A);
    take(&mut engine, B);
    // A return to A, still open in this Grok, leaves the list as it is; the
    // hook names A at the next message.
    let mut prompt = fixture["hooks"]["prompt"].clone();
    prompt["sessionId"] = serde_json::Value::from(A);
    let answer = crate::known_cli::grok::CLI.helper_answer(
        &prompt,
        &crate::conversation::helper::HelperEnv {
            token: Some(SECRET.to_string()),
            time_ms: 1_797_396_760_000,
        },
    );
    let report = answer.report.expect("the hook reports");
    let mut body = hook(A, 1_797_396_760_000);
    body.event = report.event;
    body.id = report.id;
    engine.judge_socket_report(&body).expect("accepted");
    assert_eq!(recorded_id(&engine).as_deref(), Some(A), "a return to A");
    take(&mut engine, A);
    take(&mut engine, C);
    take(&mut engine, A);
    take(&mut engine, A);
    let row = engine
        .session_store
        .tab_conversation(TAB, "grok")
        .expect("read")
        .expect("a row");
    assert!(row.used);
    stop(&mut engine);
}

#[test]
fn rows_and_hooks_of_another_process_session_change_nothing() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (start, watch, pid) = running_tab(&mut engine, folder.path());
    let TabStart::New(Some(chosen)) = start else {
        panic!("{start:?}");
    };
    // Process 1 runs in a session of its own, as a Grok nested in another
    // terminal of the tab's agent would.
    offer(&mut engine, &watch, list(&[(A, pid), (OTHER, 1)], 100));
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    assert_eq!(
        engine.judge_socket_report(&hook(OTHER, 200)),
        Err(ReportRejection::NotListed),
        "a hook with the right secret for another session's conversation"
    );
    assert_eq!(
        engine.judge_socket_report(&hook(chosen.as_str(), 300)),
        Err(ReportRejection::NotListed),
        "a hook for a conversation no list names"
    );
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    stop(&mut engine);
}

#[test]
fn an_older_list_change_arriving_after_a_newer_hook_does_not_move_the_record() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (_, watch, pid) = running_tab(&mut engine, folder.path());
    offer(&mut engine, &watch, list(&[(A, pid), (B, pid)], 100));
    assert_eq!(recorded_id(&engine).as_deref(), Some(B));
    engine.judge_socket_report(&hook(A, 300)).expect("accepted");
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    offer(
        &mut engine,
        &watch,
        list(&[(A, pid), (B, pid), (C, pid)], 200),
    );
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(A),
        "the hook is newer"
    );
    offer(
        &mut engine,
        &watch,
        list(&[(A, pid), (C, pid), (B, pid)], 400),
    );
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(B),
        "a newer list wins"
    );
    stop(&mut engine);
}

/// Poll the tab until `done` or ten seconds pass.
fn poll_until(engine: &mut Engine, what: &str, done: impl Fn(&Engine) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        engine.poll_conversation_reports();
        if done(engine) {
            return;
        }
        assert!(Instant::now() < deadline, "{what} never happened");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_reopen_whose_list_names_another_conversation_before_anybody_typed_is_stopped_and_keeps_its_record()
 {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    record(&engine, A);
    let (start, watch, pid) = running_tab(&mut engine, folder.path());
    assert_eq!(
        start,
        TabStart::Reopen(ConversationId::parse(A).expect("id"))
    );
    // Let the process print Grok's sentence before the list arrives.
    std::thread::sleep(Duration::from_millis(300));
    watch.offer(list(&[(OTHER, pid)], 100));
    poll_until(&mut engine, "the stop", |engine| {
        !engine.providers.contains_key(TabIdRef::new(TAB))
    });
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    let verdict = engine.tab_run_verdict(TAB).expect("the card");
    assert_eq!(
        verdict.ending,
        TabRunEnding::ConversationMissing {
            wording: MissingWording::Gone
        },
        "Grok's own sentence words it: {:?}",
        verdict.excerpt
    );
}

#[test]
fn a_reopen_whose_list_names_its_conversation_runs_on() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    record(&engine, A);
    let (_, watch, pid) = running_tab(&mut engine, folder.path());
    offer(&mut engine, &watch, list(&[(A, pid)], 100));
    assert!(engine.providers.contains_key(TabIdRef::new(TAB)));
    assert!(engine.tab_run_verdict(TAB).is_none());
    assert_eq!(engine.tracked_reopen_unconfirmed(TabIdRef::new(TAB)), None);
    stop(&mut engine);
}

#[test]
fn after_somebody_typed_a_reopen_keeps_its_record_past_groks_own_new_conversation_and_follows_the_pick()
 {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    record(&engine, A);
    let (_, watch, pid) = running_tab(&mut engine, folder.path());
    engine.note_pty_input(TAB);
    offer(&mut engine, &watch, list(&[(OTHER, pid)], 100));
    assert!(
        engine.providers.contains_key(TabIdRef::new(TAB)),
        "still running"
    );
    assert!(engine.tab_run_verdict(TAB).is_none());
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(A),
        "the conversation Grok opened by itself is not the person's pick"
    );
    // A conversation picked in Grok's picker is added as the last row.
    offer(&mut engine, &watch, list(&[(OTHER, pid), (B, pid)], 200));
    assert_eq!(recorded_id(&engine).as_deref(), Some(B));
    stop(&mut engine);
}

/// The report the helper posts for the recorded hook input `name`, naming
/// `id`, at `time_ms`.
fn recorded_hook(name: &str, id: &str, time_ms: u64) -> SocketReport {
    let fixture: serde_json::Value = serde_json::from_str(FIXTURE).expect("the fixture");
    let mut input = fixture["hooks"][name].clone();
    input["sessionId"] = serde_json::Value::from(id);
    input["session_id"] = serde_json::Value::from(id);
    let answer = crate::known_cli::grok::CLI.helper_answer(
        &input,
        &crate::conversation::helper::HelperEnv {
            token: Some(SECRET.to_string()),
            time_ms,
        },
    );
    let report = answer.report.expect("the hook reports");
    SocketReport {
        event: report.event,
        id: report.id,
        ..hook(id, time_ms)
    }
}

/// A reopen of `A`, which Grok does not find, in a tab somebody typed in.
fn missing_reopen_after_typing(engine: &mut Engine, folder: &Path) -> (ListWatch, u32) {
    record(engine, A);
    let (start, watch, pid) = running_tab(engine, folder);
    assert_eq!(
        start,
        TabStart::Reopen(ConversationId::parse(A).expect("id"))
    );
    engine.note_pty_input(TAB);
    (watch, pid)
}

#[test]
fn after_somebody_typed_groks_own_conversation_never_takes_the_record_until_a_message_is_sent_in_it()
 {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (watch, pid) = missing_reopen_after_typing(&mut engine, folder.path());
    // The list names Grok's own conversation first, then its hook does, twice.
    offer(&mut engine, &watch, list(&[(OTHER, pid)], 100));
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    let _ = engine.judge_socket_report(&recorded_hook("start", OTHER, 200));
    let _ = engine.judge_socket_report(&recorded_hook("start", OTHER, 300));
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(A),
        "the hook of the conversation Grok opened by itself"
    );
    engine
        .judge_socket_report(&recorded_hook("prompt", OTHER, 400))
        .expect("a message is accepted");
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(OTHER),
        "a message sent in it is the person's choice"
    );
    assert!(engine.providers.contains_key(TabIdRef::new(TAB)));
    stop(&mut engine);
}

#[test]
fn after_somebody_typed_groks_own_conversation_named_by_its_hook_first_never_takes_the_record_and_the_next_list_row_does()
 {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (watch, pid) = missing_reopen_after_typing(&mut engine, folder.path());
    // The hook arrives while the list that names its conversation is read but
    // not yet taken, and is older than that list.
    watch.offer(list(&[(OTHER, pid)], 300));
    let _ = engine.judge_socket_report(&recorded_hook("start", OTHER, 200));
    offer(&mut engine, &watch, list(&[(OTHER, pid)], 350));
    let _ = engine.judge_socket_report(&recorded_hook("start", OTHER, 400));
    assert_eq!(recorded_id(&engine).as_deref(), Some(A));
    offer(&mut engine, &watch, list(&[(OTHER, pid), (B, pid)], 500));
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(B),
        "a conversation the list names after Grok's own"
    );
    stop(&mut engine);
}

#[test]
fn after_somebody_typed_a_conversation_the_hook_reports_loaded_is_followed_in_either_order_with_the_list()
 {
    for hook_first in [false, true] {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = grok_engine(folder.path());
        let (watch, pid) = missing_reopen_after_typing(&mut engine, folder.path());
        if hook_first {
            // The list that names the pick is read but not taken yet, and
            // the hook ran after it was written.
            watch.offer(list(&[(B, pid)], 100));
            engine
                .judge_socket_report(&recorded_hook("load", B, 150))
                .expect("the load is accepted");
        } else {
            // The list is taken first, and the hook ran before it was written.
            offer(&mut engine, &watch, list(&[(B, pid)], 100));
            engine
                .judge_socket_report(&recorded_hook("load", B, 50))
                .expect("the load is accepted");
        }
        assert_eq!(
            recorded_id(&engine).as_deref(),
            Some(B),
            "hook first: {hook_first}"
        );
        stop(&mut engine);
    }
}

#[test]
fn a_hook_for_a_conversation_the_newest_list_names_is_accepted_before_the_engine_took_that_list() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (_, watch, pid) = running_tab(&mut engine, folder.path());
    offer(&mut engine, &watch, list(&[(A, pid)], 100));
    watch.offer(list(&[(A, pid), (B, pid)], 200));
    engine
        .judge_socket_report(&recorded_hook("start", B, 300))
        .expect("the newest list names it");
    assert_eq!(recorded_id(&engine).as_deref(), Some(B));
    stop(&mut engine);
}

#[test]
fn a_fork_grok_writes_in_two_steps_ends_on_the_fork_without_passing_through_the_one_before() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = grok_engine(folder.path());
    let (_, watch, pid) = running_tab(&mut engine, folder.path());
    offer(&mut engine, &watch, list(&[(A, pid), (B, pid)], 100));
    assert_eq!(recorded_id(&engine).as_deref(), Some(B));
    // B, the conversation forked, leaves first.
    offer(&mut engine, &watch, list(&[(A, pid)], 200));
    assert_eq!(
        recorded_id(&engine).as_deref(),
        Some(B),
        "A was there before"
    );
    offer(&mut engine, &watch, list(&[(A, pid), (C, pid)], 210));
    assert_eq!(recorded_id(&engine).as_deref(), Some(C));
    stop(&mut engine);
}

#[test]
fn an_exit_in_either_order_of_its_rows_leaves_the_record_and_a_row_left_for_good_counts_at_the_next_look()
 {
    for (step, expected_after_look) in [(&[(A, 0)][..], Some(A)), (&[(B, 0)][..], Some(B))] {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = grok_engine(folder.path());
        let (_, watch, pid) = running_tab(&mut engine, folder.path());
        offer(&mut engine, &watch, list(&[(A, pid), (B, pid)], 100));
        let one_left: Vec<(&str, u32)> = step.iter().map(|(id, _)| (*id, pid)).collect();
        offer(&mut engine, &watch, list(&one_left, 200));
        assert_eq!(recorded_id(&engine).as_deref(), Some(B), "{one_left:?}");
        offer(&mut engine, &watch, list(&[], 210));
        engine.poll_conversation_reports();
        assert_eq!(
            recorded_id(&engine).as_deref(),
            Some(B),
            "an exit after {one_left:?}"
        );

        // The same row left for good: the next look finds the list as it was.
        offer(&mut engine, &watch, list(&[(A, pid), (B, pid)], 300));
        offer(&mut engine, &watch, list(&one_left, 400));
        engine.poll_conversation_reports();
        assert_eq!(
            recorded_id(&engine).as_deref(),
            Some(B),
            "before the next look"
        );
        watch.look_again();
        engine.poll_conversation_reports();
        assert_eq!(
            recorded_id(&engine).as_deref(),
            expected_after_look,
            "the next look after {one_left:?}"
        );
        stop(&mut engine);
    }
}
