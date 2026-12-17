//! agy launches run through the launch worker, as dux runs them, with a
//! stand-in that writes down the arguments and variables it got. Each runs in
//! a process of its own whose `HOME` is a scratch folder holding agy's own
//! settings file, and records this dux's path as start-up records it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::{ConversationId, TabStart};
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::known_cli::KnownCli;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in: answers a version like agy, then writes each argument it got
/// and its variables, and stays until it is ended.
const STAND_IN: &str = r#"case "$1" in --version) echo "1.5.31"; exit 0 ;; esac
out="$(dirname "$0")/../record"
for word in "$@"; do printf '%s\n' "$word"; done > "$out.args"
env > "$out.env"
touch "$out.done"
sleep 30
"#;

/// The variable that tells the process of its own which launch to run.
const CHILD_ENV: &str = "DUX_TEST_AGY_LAUNCH";

/// The variable that names the scratch folder of the process of its own.
const DIR_ENV: &str = "DUX_TEST_AGY_DIR";

const REOPENED: &str = "4d22f7eb-e419-43a0-8ba7-2f38970ca8e2";

/// The title command in agy's own settings file in the launch's home.
const HOME_TITLE: &str = "home-title --short";

/// The person's settings given as JSON text, with a title command of its own.
const THEIR_JSON: &str = r#"{"model":"m","title":{"type":"command","command":"their-title"}}"#;

/// How the tab's conversation starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    New,
    Reopen,
    ContinueOnce,
}

/// The person's `--settings`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Theirs {
    None,
    Json,
    File,
}

impl Theirs {
    fn args(self) -> Vec<String> {
        let settings = match self {
            Self::None => return Vec::new(),
            Self::Json => THEIR_JSON,
            Self::File => "mine.json",
        };
        vec!["--settings".to_string(), settings.to_string()]
    }
}

/// An engine whose `agy` provider runs the stand-in at `stand_in` with the
/// person's `args` being `--model x` and `theirs`, and its agent `s1` in
/// `agent`, whose first tab's record makes its next start `start`.
fn engine_for(
    stand_in: &Path,
    agent: &Path,
    start: Start,
    theirs: Theirs,
) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    let mut config = engine.config.providers.commands["agy"].clone();
    config.command = stand_in.to_string_lossy().into_owned();
    config.args = vec!["--model".into(), "x".into()];
    config.args.extend(theirs.args());
    config.resume_args = Some(vec!["--continue".to_string()]);
    config.cli = Some("agy".to_string());
    engine
        .config
        .providers
        .commands
        .insert("agy".to_string(), config);
    engine.know_provider_cli_for_tests("agy", KnownCli::Agy, "1.5.31");
    let mut session = sample_standalone_session("s1", &agent.to_string_lossy());
    session.provider = ProviderKind::new("agy");
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session);
    let row = |conversation_id: Option<&str>, used, continue_once| TabConversation {
        tab_id: "s1-slot".into(),
        provider: "agy".into(),
        cli: "agy".into(),
        conversation_id: conversation_id.map(str::to_string),
        used,
        continue_once,
    };
    match start {
        Start::New => {}
        Start::Reopen => engine
            .session_store
            .put_tab_conversation(&row(Some(REOPENED), true, false))
            .expect("seed"),
        Start::ContinueOnce => engine
            .session_store
            .put_tab_conversation(&row(None, false, true))
            .expect("seed"),
    }
    (engine, tmp)
}

/// What one launch gave the stand-in, its arguments and its variables, and
/// what its worker said to the engine before the launch was ready.
struct Received {
    args: Vec<String>,
    env: Vec<(String, String)>,
    said: Vec<WorkerEvent>,
}

impl Received {
    fn variable(&self, name: &str) -> Option<&str> {
        self.env
            .iter()
            .rev()
            .find(|(set, _)| set == name)
            .map(|(_, value)| value.as_str())
    }
}

/// Launch agent `s1`'s first tab on the stand-in in `dir` as a real launch
/// does, and answer the plan's start and what the stand-in received.
fn launch(dir: &Path, start: Start, theirs: Theirs) -> (TabStart, Received) {
    for stale in ["args", "env", "done"] {
        let _ = std::fs::remove_file(dir.join(format!("record.{stale}")));
    }
    let agent = dir.join("agent");
    std::fs::create_dir_all(&agent).expect("agent folder");
    // Tests may run only a few programs, by file name; the stand-in takes one.
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).expect("its folder");
    let stand_in = bin.join("sh");
    crate::conversation::test_scripts::write(&stand_in, STAND_IN);
    let (engine, _tmp) = engine_for(&stand_in, &agent, start, theirs);
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("agy")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let plan_start = request.plan.start.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let mut said = Vec::new();
    let client = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a launch answer")
        {
            WorkerEvent::AgentLaunchReady(ready) => break ready.client,
            WorkerEvent::AgentLaunchFailed(failed) => {
                panic!("the launch failed: {}", failed.message)
            }
            other => said.push(other),
        }
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    client.terminate();
    let read = |suffix: &str| {
        std::fs::read_to_string(dir.join(format!("record.{suffix}"))).expect("a record")
    };
    let received = Received {
        args: read("args").lines().map(str::to_string).collect(),
        env: read("env")
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect(),
        said,
    };
    (plan_start, received)
}

/// The scratch folder and home of the process of its own; `None` outside it.
fn child_dir() -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os(DIR_ENV)?);
    let home = home::home_dir().expect("a home");
    Some((dir, home))
}

/// The settings value of the last `--settings` in `args`, and the arguments
/// before it.
fn split_settings(args: &[String]) -> (Vec<String>, serde_json::Value) {
    let at = args
        .iter()
        .rposition(|arg| arg == "--settings")
        .expect("dux's --settings");
    assert_eq!(at + 2, args.len(), "dux's --settings is last: {args:?}");
    let value = serde_json::from_str(&args[at + 1]).expect("JSON");
    (args[..at].to_vec(), value)
}

fn check(dir: &Path, start: Start, theirs: Theirs) {
    let (plan_start, received) = launch(dir, start, theirs);
    let case = format!("{start:?} with {theirs:?}");
    // The launcher's path stays when an update moves dux, which this launch names
    // only in a variable.
    let launcher = crate::conversation::launcher::launch_home()
        .map(|home| crate::conversation::launcher::launcher_path(&home))
        .expect("the launches' home");
    let duxs_title = serde_json::json!({
        "type": "command",
        "command": format!("'{}' agy", launcher.display()),
    });
    let before: Vec<String> = match (start, &plan_start) {
        (Start::New, TabStart::New(None)) | (Start::ContinueOnce, TabStart::ContinueOnce) => {
            vec!["--model".into(), "x".into()]
        }
        (Start::Reopen, TabStart::Reopen(id)) => {
            assert_eq!(id, &ConversationId::parse(REOPENED).expect("id"));
            vec![
                "--model".into(),
                "x".into(),
                "--conversation".into(),
                REOPENED.into(),
            ]
        }
        other => panic!("{case}: {other:?}"),
    };
    let mut args = received.args.clone();
    if start == Start::ContinueOnce {
        // The person's arguments, then dux's, then the provider's "continue".
        assert_eq!(
            args.pop().as_deref(),
            Some("--continue"),
            "{case}: {:?}",
            received.args
        );
    }
    let (got_before, settings) = split_settings(&args);
    assert_eq!(got_before, before, "{case}");
    let (expected_settings, title_command) = match theirs {
        Theirs::None => (serde_json::json!({ "title": duxs_title }), HOME_TITLE),
        Theirs::Json => (
            serde_json::json!({ "model": "m", "title": duxs_title }),
            "their-title",
        ),
        Theirs::File => unreachable!(),
    };
    assert_eq!(settings, expected_settings, "{case}");
    assert_eq!(
        received.variable(super::TITLE_COMMAND_VARIABLE),
        Some(title_command),
        "{case}"
    );
    assert_eq!(
        received.variable("AGY_CLI_DISABLE_AUTO_UPDATE"),
        Some("true"),
        "{case}"
    );
    assert_eq!(
        received.variable(crate::conversation::report::BIN_VARIABLE),
        Some(dir.join("dux").to_string_lossy().as_ref()),
        "{case}"
    );
    assert!(
        received
            .variable(crate::conversation::report::TOKEN_VARIABLE)
            .is_some_and(|secret| secret.len() == 32),
        "{case}"
    );
}

/// A title in agy's settings file that is not a command: dux's title runs in
/// its place, the launch says so once under the provider's name, and its
/// words carry none of the file's text.
fn check_title_not_a_command(dir: &Path, file: &Path) {
    std::fs::write(file, r#"{"title":{"type":"text","text":"secret-words"}}"#)
        .expect("agy's settings");
    let (_, received) = launch(dir, Start::New, Theirs::None);
    assert_eq!(received.variable(super::TITLE_COMMAND_VARIABLE), None);
    let told: Vec<(&String, String)> = received
        .said
        .iter()
        .filter_map(|event| match event {
            WorkerEvent::SayOnce { name, sentence } => Some((name, sentence.plain())),
            _ => None,
        })
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "agy_title_not_a_command:agy");
    assert!(
        told[0].1.contains(&file.display().to_string()),
        "{}",
        told[0].1
    );
    assert!(!told[0].1.contains("secret-words"), "{}", told[0].1);
}

/// A provider whose `--settings` names a file runs as any other command: the
/// person's arguments as written, and nothing of dux's.
fn check_file(dir: &Path) {
    let (plan_start, received) = launch(dir, Start::Reopen, Theirs::File);
    assert!(matches!(plan_start, TabStart::AsToday(_)), "{plan_start:?}");
    let theirs = ["--model", "x", "--settings", "mine.json"];
    assert!(
        received.args == theirs || received.args[..] == [&theirs[..], &["--continue"]].concat(),
        "{:?}",
        received.args
    );
    assert_eq!(received.variable(super::TITLE_COMMAND_VARIABLE), None);
    assert_eq!(
        received.variable(crate::conversation::report::TOKEN_VARIABLE),
        None
    );
}

/// Run only by the tests below, in a process of its own whose `HOME` they chose.
#[test]
#[ignore = "helper process for the agy launch tests"]
fn launch_agy_in_a_home_of_its_own() {
    let Some((dir, home)) = child_dir() else {
        return;
    };
    let file = home.join(super::SETTINGS_FILE);
    std::fs::create_dir_all(file.parent().expect("folder")).expect("folder");
    std::fs::write(
        &file,
        format!(r#"{{"title":{{"type":"command","command":"{HOME_TITLE}"}},"model":"home"}}"#),
    )
    .expect("agy's settings");
    crate::conversation::report::set_report_binary(dir.join("dux"));
    crate::conversation::launcher::test_home::choose(&home);
    match std::env::var(CHILD_ENV).as_deref() {
        Ok("file") => check_file(&dir),
        Ok("title_not_a_command") => {
            check_title_not_a_command(&dir, &file);
            return;
        }
        Ok("json") => {
            for start in [Start::New, Start::Reopen, Start::ContinueOnce] {
                check(&dir, start, Theirs::Json);
            }
        }
        Ok("none") => {
            for start in [Start::New, Start::Reopen, Start::ContinueOnce] {
                check(&dir, start, Theirs::None);
            }
        }
        other => panic!("no launch named: {other:?}"),
    }
    assert_eq!(
        std::fs::read_to_string(&file).expect("agy's settings"),
        format!(r#"{{"title":{{"type":"command","command":"{HOME_TITLE}"}},"model":"home"}}"#),
        "dux never writes agy's file"
    );
}

/// Run [`launch_agy_in_a_home_of_its_own`] for `which` in a process whose home
/// is a scratch folder.
fn in_a_home_of_its_own(which: &str) {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).expect("home");
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "known_cli::agy::launch_tests::launch_agy_in_a_home_of_its_own",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, which)
        .env(DIR_ENV, dir.path())
        .env("HOME", &home)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run the child");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn each_start_gets_duxs_title_and_hands_the_title_command_of_agys_own_file_to_the_helper() {
    in_a_home_of_its_own("none");
}

#[test]
fn each_start_merges_the_persons_json_settings_and_hands_their_title_command_to_the_helper() {
    in_a_home_of_its_own("json");
}

#[test]
fn a_title_in_agys_own_file_that_is_not_a_command_is_said_once() {
    in_a_home_of_its_own("title_not_a_command");
}

#[test]
fn a_provider_whose_settings_name_a_file_runs_as_any_other_command() {
    in_a_home_of_its_own("file");
}
