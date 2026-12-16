//! An `OpenCode` tab's conversation: a reopen of one that does not exist gives
//! the card and never an empty conversation, whether `OpenCode` says so before
//! the launch or its plugin's first report shows the home screen.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::conversation::{KnownCli, MissingWording, TabStart};
use crate::engine::Engine;
use crate::engine::test_support::{sample_project, sample_session, test_engine};
use crate::ids::{TabId, TabIdRef};
use crate::model::{ConversationStart, ProviderKind};
use crate::pty::PtyClient;
use crate::tab_verdict::TabRunEnding;
use crate::worker::{AgentLaunchRequest, WorkerEvent};

const SECRET: &str = "duxtrialtoken0123456789abcdefABCD";
const TAB: &str = "s1-slot";
const ID: &str = "ses_d854af984ffeUVp84sjuxNt8Fc";

/// An engine whose `opencode` provider runs `command`, known as `OpenCode`
/// 2.4.4, with agent `s1` in `folder` on it.
fn opencode_engine(folder: &Path, command: &str) -> (Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    let provider = engine
        .config
        .providers
        .commands
        .get_mut("opencode")
        .expect("an opencode provider");
    provider.command = command.to_string();
    // The test engine's `-c` is OpenCode's own continue, which turns tracking off.
    provider.args = Vec::new();
    engine.know_provider_cli_for_tests("opencode", KnownCli::OpenCode, "2.4.4");
    engine
        .projects
        .push(sample_project("p1", folder.to_string_lossy().as_ref()));
    let mut session = sample_session("s1", "p1", "feat");
    session.provider = ProviderKind::new("opencode");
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

/// The launch of the first tab dux would dispatch now.
fn launch_request(engine: &mut Engine) -> AgentLaunchRequest {
    let session = engine.session_by_id("s1").cloned().expect("agent");
    engine.build_tab_launch_request(
        TabId::new(TAB),
        Some(ProviderKind::new("opencode")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    )
}

/// Whether the recorded conversation holds a message.
#[derive(Clone, Copy)]
enum Held {
    AMessage,
    Nothing,
}

/// Record the tab's conversation.
fn record(engine: &Engine, held: Held) {
    engine
        .session_store
        .put_tab_conversation(&crate::storage::TabConversation {
            tab_id: TAB.to_string(),
            provider: "opencode".to_string(),
            cli: "opencode".to_string(),
            conversation_id: Some(ID.to_string()),
            used: matches!(held, Held::AMessage),
            continue_once: false,
        })
        .expect("record");
}

fn row(engine: &Engine) -> crate::storage::TabConversation {
    engine
        .session_store
        .tab_conversation(TAB, "opencode")
        .expect("read")
        .expect("a row")
}

/// Ready the tab's launch as its dispatch does, give it the test secret, and
/// run in its place a process that prints the plugin's report of `shown`, the
/// conversation and whether it is used or `- 0` for the home screen, signed as
/// the plugin signs it.
fn launch_showing(engine: &mut Engine, folder: &Path, shown: &str) -> AgentLaunchRequest {
    let request = launch_request(engine);
    assert!(
        engine.begin_tracked_launch(&request).is_none(),
        "not blocked"
    );
    engine.set_launch_secret_for_tests(TAB, SECRET);
    // The pid is the process's own, so the line is signed inside the script.
    let script = format!(
        "body=\"DUX1 opencode $$ 100 {shown}\"; \
         mac=$(printf '%s:%s' \"$body\" \"$DUX_REPORT_TOKEN\" | sha256sum | cut -c1-32); \
         printf 'OpenCode\\n\\033]1;%s %s\\007' \"$body\" \"$mac\"; sleep 5"
    );
    let env = vec![("DUX_REPORT_TOKEN".to_string(), SECRET.to_string())];
    let client = PtyClient::spawn_with_env_opts(
        "sh",
        &["-c".to_string(), script],
        folder,
        24,
        80,
        100,
        crate::pty::PtySpawnOptions {
            agent_environment: None,
            env: &env,
            track_agent_signals: true,
            reads_conversation_reports: true,
            identity: &crate::term_identity::TerminalIdentity::default(),
        },
    )
    .expect("spawn sh");
    engine.providers.insert(TabId::new(TAB), client);
    request
}

fn launch_showing_home(engine: &mut Engine, folder: &Path) -> AgentLaunchRequest {
    launch_showing(engine, folder, "- 0")
}

/// Poll the tab's reports until `done` or ten seconds pass.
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

/// Whether the tab's launch has taken a report.
fn report_taken(engine: &Engine) -> bool {
    engine.launch_took_report_for_tests(TAB)
}

fn stop(engine: &mut Engine) {
    if let Some(client) = engine.providers.remove(TabIdRef::new(TAB)) {
        client.terminate();
    }
}

#[test]
fn a_reopen_whose_first_report_shows_home_is_stopped_and_keeps_its_record() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::AMessage);
    let request = launch_showing_home(&mut engine, folder.path());
    assert_eq!(
        request.plan.start,
        TabStart::Reopen(crate::conversation::ConversationId::parse(ID).unwrap())
    );
    poll_until(&mut engine, "the stop", |engine| {
        !engine.providers.contains_key(TabIdRef::new(TAB))
    });
    let kept = row(&engine);
    assert_eq!(kept.conversation_id.as_deref(), Some(ID));
    assert!(kept.used);
    let verdict = engine.tab_run_verdict(TAB).expect("the card");
    assert_eq!(
        verdict.ending,
        TabRunEnding::ConversationMissing {
            wording: MissingWording::DidNotOpen
        }
    );
    assert!(verdict.ending.offers_new_conversation());
}

#[test]
fn a_reopen_whose_first_report_names_its_conversation_runs_on_confirmed() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::AMessage);
    launch_showing(&mut engine, folder.path(), &format!("{ID} 1"));
    poll_until(&mut engine, "the report", report_taken);
    assert!(
        engine.providers.contains_key(TabIdRef::new(TAB)),
        "still running"
    );
    assert!(engine.tab_run_verdict(TAB).is_none());
    assert_eq!(
        engine.tracked_reopen_unconfirmed(TabIdRef::new(TAB)),
        None,
        "confirmed"
    );
    assert_eq!(row(&engine).conversation_id.as_deref(), Some(ID));
    stop(&mut engine);
}

#[test]
fn a_reopen_whose_first_report_names_another_conversation_is_stopped_and_keeps_its_record() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::AMessage);
    launch_showing(
        &mut engine,
        folder.path(),
        "ses_d854af984ffeOtherConvXYZ12 1",
    );
    poll_until(&mut engine, "the stop", |engine| {
        !engine.providers.contains_key(TabIdRef::new(TAB))
    });
    assert_eq!(row(&engine).conversation_id.as_deref(), Some(ID));
    assert_eq!(
        engine.tab_run_verdict(TAB).expect("the card").ending,
        TabRunEnding::ConversationMissing {
            wording: MissingWording::DidNotOpen
        }
    );
}

#[test]
fn a_stop_that_finds_no_process_is_tried_once_and_says_why_in_the_log() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::AMessage);
    let request = launch_request(&mut engine);
    assert!(engine.begin_tracked_launch(&request).is_none());
    let home = crate::conversation::Report {
        origin: crate::conversation::ReportOrigin::Feature,
        time_ms: 100,
        pid: None,
        event: crate::conversation::ReportEvent::NothingOpen,
    };
    engine
        .accept_conversation_report(TabIdRef::new(TAB), request.plan.launch_id, home)
        .expect("accepted");
    let ((), lines) = crate::logger::capture_for_test(|| {
        for _ in 0..3 {
            engine.poll_conversation_reports();
        }
    });
    let about_tab: Vec<&String> = lines.iter().filter(|line| line.contains(TAB)).collect();
    assert_eq!(about_tab.len(), 1, "{lines:?}");
    assert!(about_tab[0].contains("no process"), "{about_tab:?}");
}

#[test]
fn a_new_conversation_whose_first_report_shows_home_runs_on() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::Nothing);
    let request = launch_showing_home(&mut engine, folder.path());
    assert!(matches!(request.plan.start, TabStart::New(Some(_))));
    poll_until(&mut engine, "the report", report_taken);
    assert!(
        engine.providers.contains_key(TabIdRef::new(TAB)),
        "still running"
    );
    assert!(engine.tab_run_verdict(TAB).is_none());
    assert_eq!(row(&engine).conversation_id.as_deref(), Some(ID));
    stop(&mut engine);
}

#[test]
fn a_reopen_showing_home_after_somebody_typed_runs_on() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    record(&engine, Held::AMessage);
    launch_showing_home(&mut engine, folder.path());
    engine.note_pty_input(TAB);
    poll_until(&mut engine, "the report", report_taken);
    assert!(
        engine.providers.contains_key(TabIdRef::new(TAB)),
        "still running"
    );
    assert!(engine.tab_run_verdict(TAB).is_none());
    let kept = row(&engine);
    assert_eq!(kept.conversation_id.as_deref(), Some(ID));
    assert!(kept.used);
    stop(&mut engine);
}

/// A stand-in `opencode` that answers `api` with `api`, and otherwise waits
/// as `OpenCode`'s screen would.
fn stand_in(dir: &Path, api: &str) -> String {
    let path = dir.join("opencode");
    crate::conversation::test_scripts::write(
        &path,
        &format!("case \"$1\" in\n--version) echo 2.4.4 ;;\napi) {api} ;;\n*) sleep 5 ;;\nesac\n"),
    );
    path.display().to_string()
}

/// What the launch worker does with the tab's reopen when `OpenCode` answers
/// `api` with `api`, in a process whose launches' home is `home`: `true` when
/// it goes on to start `OpenCode`, which the test guard refuses, and `false`
/// when it gives the card.
fn reopen_launches(api: &str, home: &Path) -> bool {
    let bin = tempfile::tempdir().expect("bin");
    let folder = tempfile::tempdir().expect("folder");
    let command = stand_in(bin.path(), api);
    let (mut engine, _tmp) = opencode_engine(folder.path(), &command);
    record(&engine, Held::AMessage);
    let request = launch_request(&mut engine);
    assert!(matches!(request.plan.start, TabStart::Reopen(_)));
    let (tx, rx) = mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let failed = rx
        .try_iter()
        .find_map(|event| match event {
            WorkerEvent::AgentLaunchFailed(failed) => Some(failed),
            _ => None,
        })
        .expect("the launch ended");
    let plugin = crate::conversation::launcher::reporters_dir(home).join("opencode/tui.ts");
    if failed.request.plan.conversation_missing.is_none() {
        assert!(
            failed.message.message().contains("test guard"),
            "it reached the start: {}",
            failed.message.message()
        );
        assert!(plugin.exists(), "the plugin is written for the launch");
        return true;
    }
    assert!(
        !plugin.exists(),
        "nothing is set up for a launch that does not start"
    );
    engine.process_worker_event(WorkerEvent::AgentLaunchFailed(failed));
    let verdict = engine.tab_run_verdict(TAB).expect("the card");
    assert_eq!(
        verdict.ending,
        TabRunEnding::ConversationMissing {
            wording: MissingWording::Gone
        }
    );
    assert!(verdict.ending.offers_new_conversation());
    let kept = row(&engine);
    assert_eq!(kept.conversation_id.as_deref(), Some(ID));
    assert!(kept.used);
    false
}

/// The variable that gives the process of its own the stand-in's `api` answer.
const API_ENV: &str = "DUX_TEST_OPENCODE_API";

/// The variable that tells the process of its own what the reopen leads to:
/// [`LAUNCH`] or [`CARD`].
const LEADS_TO_ENV: &str = "DUX_TEST_OPENCODE_LEADS_TO";

/// The reopen goes on to start `OpenCode`.
const LAUNCH: &str = "launch";

/// The reopen gives the card and starts nothing.
const CARD: &str = "card";

/// Run only by [`reopen_in_a_home_of_its_own`], in a process of its own whose
/// `HOME` it chose, which that process chooses as its launches' home.
#[test]
#[ignore = "helper process for the OpenCode reopen tests"]
fn reopen_opencode_in_a_home_of_its_own() {
    let (Some(api), Some(leads_to)) = (std::env::var_os(API_ENV), std::env::var_os(LEADS_TO_ENV))
    else {
        return;
    };
    let home = home::home_dir().expect("a home");
    crate::conversation::launcher::test_home::choose(&home);
    assert_eq!(
        reopen_launches(api.to_str().expect("text"), &home),
        leads_to == LAUNCH
    );
}

/// That the reopen leads to `leads_to` when `OpenCode` answers `api` with
/// `api`, asked in a process whose home is a scratch folder.
fn reopen_in_a_home_of_its_own(api: &str, leads_to: &str) {
    let home = tempfile::tempdir().expect("home");
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "engine::opencode_conversation_tests::reopen_opencode_in_a_home_of_its_own",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(API_ENV, api)
        .env(LEADS_TO_ENV, leads_to)
        .env("HOME", home.path())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run the child");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{api}\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn opencode_answering_found_not_found_an_error_and_silence_leads_to_launch_card_launch_launch() {
    reopen_in_a_home_of_its_own("echo '{\"id\":\"x\"}'", LAUNCH);
    reopen_in_a_home_of_its_own("echo '{\"_tag\":\"SessionNotFoundError\"}'; exit 1", CARD);
    reopen_in_a_home_of_its_own("echo 'connection refused' >&2; exit 1", LAUNCH);
    reopen_in_a_home_of_its_own("sleep 30", LAUNCH);
}

#[test]
fn the_existence_question_gets_the_variables_the_launch_gets() {
    let bin = tempfile::tempdir().expect("bin");
    let folder = tempfile::tempdir().expect("folder");
    let seen = bin.path().join("seen");
    let command = stand_in(
        bin.path(),
        &format!("env > '{}'; echo '{{\"id\":\"x\"}}'", seen.display()),
    );
    let (mut engine, _tmp) = opencode_engine(folder.path(), &command);
    engine
        .config
        .env
        .insert("DUX_TEST_ASKED".to_string(), "from-env".to_string());
    record(&engine, Held::AMessage);
    let request = launch_request(&mut engine);
    let (tx, _rx) = mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let asked = std::fs::read_to_string(&seen).expect("asked");
    for wanted in [
        "DUX_TEST_ASKED=from-env",
        "OPENCODE_DISABLE_AUTOUPDATE=true",
    ] {
        assert!(
            asked.lines().any(|line| line == wanted),
            "{wanted}: {asked}"
        );
    }
}

#[test]
fn an_agent_that_ran_opencode_before_continues_once_and_its_other_tabs_start_new() {
    let folder = tempfile::tempdir().expect("folder");
    let (mut engine, _tmp) = opencode_engine(folder.path(), "opencode");
    let mut session = engine.session_by_id("s1").cloned().expect("agent");
    session.started_providers = vec!["opencode".to_string()];
    engine
        .session_store
        .upsert_session(&session)
        .expect("persist the agent");
    engine.sessions = vec![session];
    engine.seed_earlier_conversations();
    engine.seed_earlier_conversations();
    let rows = engine.session_store.tab_conversations().expect("rows");
    assert_eq!(rows.len(), 1, "one row, however often it is seeded");
    assert!(rows[0].continue_once && rows[0].conversation_id.is_none());

    let request = launch_request(&mut engine);
    assert_eq!(request.plan.start, TabStart::ContinueOnce);
    assert_eq!(
        request.plan.launch_args(&request.provider_config),
        vec!["--continue".to_string()]
    );
    assert!(
        request
            .plan
            .env
            .iter()
            .any(|(name, _)| name == crate::conversation::report::TOKEN_VARIABLE),
        "the plugin's report is still read"
    );

    let session = engine.session_by_id("s1").cloned().expect("agent");
    let extra = engine.tab_resume_decision(
        &session,
        TabIdRef::new("extra-tab"),
        &ProviderKind::new("opencode"),
        ConversationStart::Resume,
        crate::engine::ResumeStart::Eligible,
    );
    assert!(
        matches!(&extra, TabStart::New(Some(id)) if id.as_str().starts_with("ses_")),
        "{extra:?}"
    );
}
