//! An Antigravity tab's conversation, from the inputs agy gave its title
//! command in recorded runs, each answered by the report helper as a launch
//! of agy runs it and posted to the engine as the control socket does.

use std::path::Path;

use crate::conversation::helper::HelperEnv;
use crate::conversation::report::SocketReport;
use crate::conversation::{ConversationId, MissingWording, TabStart};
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
    engine.know_provider_cli_for_tests("agy", crate::known_cli::agy::CLI, "1.5.31");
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
            conversation_reports_of: Some(crate::known_cli::agy::CLI),
            answers_status_question: true,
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
    let Some(report) = crate::known_cli::agy::CLI.helper_answer(input, &env).report else {
        return;
    };
    engine.accept_socket_report(&SocketReport {
        token: SECRET.to_string(),
        cli: "agy".to_string(),
        event: report.event,
        id: report.id,
        time_ms,
        transcript_path: report.transcript_path,
        status: report.status.map(|status| status.word().to_string()),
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

fn recorded(id: &str) -> crate::storage::TabConversation {
    crate::storage::TabConversation {
        tab_id: TAB.to_string(),
        provider: "agy".to_string(),
        cli: "agy".to_string(),
        conversation_id: Some(id.to_string()),
        used: true,
        continue_once: false,
    }
}

#[test]
fn a_report_of_what_the_launch_recorded_touches_no_database_and_a_change_made_since_is_followed() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    launch(&mut engine, folder.path(), None, "Antigravity");
    let showing = |id: &str| serde_json::json!({"agent_state": "idle", "conversation_id": id});
    post(&mut engine, &showing(FIRST), 100);
    assert_eq!(row(&engine), Some(recorded(FIRST)));

    // Written on a connection of its own, which dux's never hears of: a report
    // that read or wrote the database would put FIRST back.
    crate::storage::SessionStore::open_live(&engine.paths.sessions_db_path)
        .expect("another connection")
        .put_tab_conversation(&recorded(AFTER_NEW))
        .expect("write behind dux's back");
    post(&mut engine, &showing(FIRST), 200);
    assert_eq!(
        row(&engine),
        Some(recorded(AFTER_NEW)),
        "the same report again, at a later time, reads and writes nothing"
    );

    // Changed through dux, as a new conversation the person asked for would be.
    engine
        .session_store
        .put_tab_conversation(&recorded(RESUMED))
        .expect("write through dux");
    post(&mut engine, &showing(FIRST), 300);
    assert_eq!(
        row(&engine),
        Some(recorded(FIRST)),
        "the report is judged against the record as it is now"
    );
    stop(&mut engine);
}

/// The launch dux would dispatch now for the agent's first tab, restarting it.
fn restart_request(engine: &Engine) -> crate::worker::AgentLaunchRequest {
    let session = engine.session_by_id("s1").cloned().expect("agent");
    engine.build_tab_launch_request(
        TabId::new(TAB),
        Some(ProviderKind::new("agy")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    )
}

#[test]
fn without_a_control_socket_agy_continues_as_configured_and_records_nothing_while_other_clis_are_tracked()
 {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    engine.sessions[0].started_providers = vec!["agy".to_string()];
    // Its own command, so that what dux learns of it is not also agy's.
    let codex = engine
        .config
        .providers
        .commands
        .get_mut("codex")
        .expect("a codex provider");
    codex.command = "codex".to_string();
    codex.args = Vec::new();
    engine.know_provider_cli_for_tests("codex", crate::known_cli::codex::CLI, "0.177.4");
    crate::conversation::report::test_hooks::SERVES_SOCKET.with(|serves| serves.set(false));

    let (requests, lines) = crate::logger::capture_for_test(|| {
        let first = restart_request(&engine);
        let second = restart_request(&engine);
        [first, second]
    });
    let [request, _] = requests;
    assert!(
        matches!(request.plan.start, TabStart::AsToday(_)),
        "{:?}",
        request.plan.start
    );
    assert_eq!(
        request.plan.launch_args(&request.provider_config),
        ["--continue"],
        "it continues with resume_args, as an untracked provider does"
    );
    assert!(
        request
            .plan
            .env
            .iter()
            .all(|(name, _)| !name.starts_with("DUX_REPORT_")),
        "{:?}",
        request.plan.env
    );
    assert!(engine.begin_tracked_launch(&request).is_none());
    assert_eq!(row(&engine), None, "nothing is recorded for it");
    let said: Vec<&String> = lines
        .iter()
        .filter(|line| line.contains("no control socket"))
        .collect();
    assert_eq!(said.len(), 1, "dux.log says so once: {lines:?}");
    assert!(
        engine.provider_is_tracked(&ProviderKind::new("codex")),
        "a CLI that reports through its terminal is still tracked"
    );

    crate::conversation::report::test_hooks::SERVES_SOCKET.with(|serves| serves.set(true));
    assert_eq!(
        restart_request(&engine).plan.start,
        TabStart::New(None),
        "with its socket, dux keeps agy's conversations again"
    );
}

#[test]
fn the_sentence_about_a_settings_dux_cannot_add_to_tells_a_file_from_text_that_is_not_json() {
    for (value, says) in [
        ("mine.json", "names a settings file"),
        ("{\"model\":", "is not a JSON object"),
    ] {
        let folder = tempfile::tempdir().expect("folder");
        let (mut engine, _tmp) = agy_engine(folder.path());
        engine
            .config
            .providers
            .commands
            .get_mut("agy")
            .expect("agy")
            .args = vec!["--settings".to_string(), value.to_string()];
        engine.announce_untracked_providers();
        let said: Vec<String> = engine
            .unsaid_notices()
            .into_iter()
            .map(|status| status.message)
            .filter(|message| message.starts_with("Tabs of agy "))
            .collect();
        assert_eq!(said.len(), 1, "{value}: {said:?}");
        assert!(said[0].contains(says), "{value}: {}", said[0]);
    }
}

#[test]
fn trouble_with_the_persons_title_is_said_once_on_every_surface() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    let sentence = crate::prose::Prose::new().text("Your title is not a command.");
    let said = |engine: &mut Engine| {
        engine.process_worker_event(crate::worker::WorkerEvent::SayOnce {
            name: "agy_title:agy:not_a_command".to_string(),
            sentence: sentence.clone(),
        });
        engine
            .unsaid_notices()
            .into_iter()
            .filter(|status| status.message == "Your title is not a command.")
            .collect::<Vec<_>>()
    };
    let first = said(&mut engine);
    assert_eq!(first.len(), 1);
    assert_eq!(said(&mut engine).len(), 1, "a second launch adds none");
    engine.notice_shown(first[0].key.as_deref().expect("keyed"));
    assert_eq!(said(&mut engine).len(), 0, "never again once shown");
}

#[test]
fn a_reopen_that_opens_on_a_plan_waiting_for_review_is_confirmed() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    let planned = "6c8be5e1-a90a-4bc8-9e94-bff4f389d66e";
    launch(&mut engine, folder.path(), Some(planned), "Antigravity");
    replay(&mut engine, "reopen_with_a_plan_waiting");
    assert_eq!(
        engine.tracked_reopen_unconfirmed(TabIdRef::new(TAB)),
        None,
        "the reviewing state names the conversation agy opened"
    );
    assert_eq!(engine.tab_run_verdict(TAB).map(|v| v.ending.clone()), None);
    stop(&mut engine);
}

#[test]
fn without_records_agys_title_input_says_what_it_does() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = agy_engine(folder.path());
    engine.config.ui.attention_indicator = true;
    launch(&mut engine, folder.path(), None, "Antigravity");
    let all: serde_json::Value = serde_json::from_str(INPUTS).expect("the fixture reads");
    let run = all["runs"]["permissions_a_question_and_background_work"]
        .as_array()
        .expect("a run");
    // The input looked at, and what the tab shows after it.
    let moments = [
        (2, "working"),
        (3, "needs you: a pending confirmation"),
        (5, "needs you: the turn ended with nobody at the tab"),
        (11, "needs you: a question"),
        (20, "working: a background task"),
        (25, "needs you: a subagent's pending confirmation"),
        (26, "working: a subagent"),
        (29, "needs you: the subagent's end ended the turn"),
    ];
    for (at, input) in run.iter().enumerate() {
        post(&mut engine, input, input["ms"].as_u64().expect("a time"));
        engine.poll_agent_signals();
        let Some((_, expected)) = moments.iter().find(|(moment, _)| *moment == at) else {
            continue;
        };
        std::thread::sleep(crate::engine::tab_status::BLOCKED_SETTLE);
        engine.poll_agent_signals();
        let status = engine.tab_status(TAB);
        let shown = if status.needs_you {
            "needs you"
        } else if status.working {
            "working"
        } else {
            "idle"
        };
        assert!(
            expected.starts_with(shown),
            "input {at}: {shown}, not {expected}"
        );
        engine.note_agent_viewed(TAB);
        engine.agent_viewed.clear();
    }
    stop(&mut engine);
}
