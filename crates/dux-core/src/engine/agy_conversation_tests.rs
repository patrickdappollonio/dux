//! An Antigravity tab's conversation, from the inputs agy gave its title
//! command in recorded runs, each answered by the report helper as a launch
//! of agy runs it and posted to the engine as the control socket does.

use std::path::Path;

use crate::conversation::helper::HelperEnv;
use crate::conversation::report::SocketReport;
use crate::conversation::{ConversationId, KnownCli, MissingWording, TabStart};
use crate::engine::Engine;
use crate::engine::test_support::{sample_project, sample_session, test_engine};
use crate::ids::{TabId, TabIdRef};
use crate::model::{ConversationStart, ProviderKind};
use crate::pty::PtyClient;
use crate::tab_verdict::TabRunEnding;

const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
const TAB: &str = "s1-slot";
const INPUTS: &str = include_str!("../../tests/fixtures/agy_title_inputs.json");

/// The ids the recorded runs show.
const FIRST: &str = "4d22f7eb-e419-43a0-8ba7-2f38970ca8e2";
const AFTER_NEW: &str = "78756959-5aa1-447a-ab75-8008bfc3556b";
const BEFORE_RESUME: &str = "0b7417ed-844e-4fbd-8ffc-70df5bdde294";
const RESUMED: &str = "5f8407d1-33d0-46f8-87d4-bf3685562525";
const EMPTY: &str = "72d0101c-6c3c-408f-83fe-21cb30d2e17f";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";

/// An engine whose `agy` provider is known as agy 1.5.31, with agent `s1` in
/// `folder` on it.
fn agy_engine(folder: &Path) -> (Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    let provider = engine
        .config
        .providers
        .commands
        .get_mut("agy")
        .expect("an agy provider");
    provider.args = Vec::new();
    engine.know_provider_cli_for_tests("agy", KnownCli::Agy, "1.5.31");
    engine
        .projects
        .push(sample_project("p1", folder.to_string_lossy().as_ref()));
    let mut session = sample_session("s1", "p1", "feat");
    session.provider = ProviderKind::new("agy");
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

fn row(engine: &Engine) -> Option<crate::storage::TabConversation> {
    engine
        .session_store
        .tab_conversation(TAB, "agy")
        .expect("read")
}

/// Begin the tab's launch, with `recorded` as its used conversation when
/// given, and run in agy's place a process that prints `screen` and waits.
fn launch(engine: &mut Engine, folder: &Path, recorded: Option<&str>, screen: &str) -> TabStart {
    if let Some(id) = recorded {
        engine
            .session_store
            .put_tab_conversation(&crate::storage::TabConversation {
                tab_id: TAB.to_string(),
                provider: "agy".to_string(),
                cli: "agy".to_string(),
                conversation_id: Some(id.to_string()),
                used: true,
                continue_once: false,
            })
            .expect("record");
    }
    let session = engine.session_by_id("s1").cloned().expect("agent");
    let request = engine.build_tab_launch_request(
        TabId::new(TAB),
        Some(ProviderKind::new("agy")),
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
    let client = PtyClient::spawn_with_env_opts(
        "sh",
        &[
            "-c".to_string(),
            format!("printf '%s\\n' '{screen}'; sleep 5"),
        ],
        folder,
        24,
        80,
        100,
        crate::pty::PtySpawnOptions {
            agent_environment: None,
            env: &[],
            track_agent_signals: true,
            reads_conversation_reports: true,
            identity: &crate::term_identity::TerminalIdentity::default(),
        },
    )
    .expect("spawn sh");
    // The card keeps the run's last lines, so they must be on screen first.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !client.visible_text_excerpt(usize::MAX).contains(screen) {
        assert!(
            std::time::Instant::now() < deadline,
            "the screen never drew"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    engine.providers.insert(TabId::new(TAB), client);
    request.plan.start
}

/// Post what the helper reports for `input` at `time_ms`, as the socket does.
fn post(engine: &mut Engine, input: &serde_json::Value, time_ms: u64) {
    let env = HelperEnv {
        token: Some(SECRET.to_string()),
        time_ms,
    };
    let Some(report) = KnownCli::Agy.helper_answer(input, &env).report else {
        return;
    };
    engine.accept_socket_report(&SocketReport {
        token: SECRET.to_string(),
        cli: "agy".to_string(),
        event: report.event,
        id: report.id,
        time_ms,
        transcript_path: report.transcript_path,
    });
}

/// Post every input of recorded run `name` in order.
fn replay(engine: &mut Engine, name: &str) {
    let all: serde_json::Value = serde_json::from_str(INPUTS).expect("the fixture reads");
    for input in all["runs"][name].as_array().expect("a run") {
        post(engine, input, input["ms"].as_u64().expect("a time"));
    }
}

fn stop(engine: &mut Engine) {
    if let Some(client) = engine.providers.remove(TabIdRef::new(TAB)) {
        client.terminate();
    }
}

/// Replay run `name` in a tab whose record is `recorded`, and answer where
/// the record ends and the card, if any.
fn after_replay(
    name: &str,
    recorded: Option<&str>,
    screen: &str,
) -> (TabStart, Option<String>, Option<TabRunEnding>) {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    let start = launch(&mut engine, folder.path(), recorded, screen);
    replay(&mut engine, name);
    let card = engine
        .tab_run_verdict(TAB)
        .map(|verdict| verdict.ending.clone());
    let id = row(&engine).and_then(|row| row.conversation_id);
    stop(&mut engine);
    (start, id, card)
}

#[test]
fn a_first_message_records_the_conversation_agy_made() {
    let (start, id, card) = after_replay("first_message", None, "Antigravity");
    assert_eq!(start, TabStart::New(None), "agy chooses its own id");
    assert_eq!(id.as_deref(), Some(FIRST));
    assert_eq!(card, None);
}

#[test]
fn new_and_resume_while_idle_move_the_record_and_the_resume_pickers_empty_report_does_not() {
    let (_, id, card) = after_replay("new", Some(FIRST), "Antigravity");
    assert_eq!((id.as_deref(), card), (Some(AFTER_NEW), None));
    let (_, id, card) = after_replay(
        "resume_with_empty_report",
        Some(BEFORE_RESUME),
        "Antigravity",
    );
    assert_eq!((id.as_deref(), card), (Some(RESUMED), None));
}

#[test]
fn a_good_reopen_runs_on_even_of_a_conversation_without_a_message() {
    for (name, id) in [
        ("good_reopen", FIRST),
        ("good_reopen_of_an_empty_conversation", EMPTY),
    ] {
        let (start, kept, card) = after_replay(name, Some(id), "Antigravity");
        assert_eq!(
            start,
            TabStart::Reopen(ConversationId::parse(id).expect("id"))
        );
        assert_eq!((kept.as_deref(), card), (Some(id), None), "{name}");
    }
}

#[test]
fn a_reopen_agy_opens_empty_gives_the_card_and_keeps_the_record() {
    let (_, id, card) = after_replay(
        "missing",
        Some(MISSING),
        &format!("warning: conversation \"{MISSING}\" not found"),
    );
    assert_eq!(id.as_deref(), Some(MISSING));
    assert_eq!(
        card,
        Some(TabRunEnding::ConversationMissing {
            wording: MissingWording::Gone
        })
    );
}

#[test]
fn two_reports_that_arrive_out_of_order_end_on_the_newer() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    launch(&mut engine, folder.path(), Some(FIRST), "Antigravity");
    let showing = |id: &str| serde_json::json!({"agent_state": "idle", "conversation_id": id});
    post(&mut engine, &showing(FIRST), 100);
    post(&mut engine, &showing(AFTER_NEW), 300);
    post(&mut engine, &showing(FIRST), 200);
    assert_eq!(
        row(&engine).and_then(|row| row.conversation_id).as_deref(),
        Some(AFTER_NEW)
    );
    stop(&mut engine);
}
