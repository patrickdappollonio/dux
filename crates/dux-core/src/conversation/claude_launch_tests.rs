//! Claude launches run through the launch worker, as dux runs them, with a
//! stand-in named `claude` that writes down the arguments and variables it got.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::conversation::{ConversationId, KnownCli, TabStart};
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in: answers a version like Claude, then writes each argument it
/// got, `DISABLE_AUTOUPDATER`, `DUX_REPORT_TOKEN`, and the file its last
/// `--settings` names while the launch runs.
const STAND_IN: &str = r#"case "$1" in --version) echo "2.1.348 (Claude Code)"; exit 0 ;; esac
out="$(dirname "$0")/record"
for word in "$@"; do printf '%s\n' "$word"; done > "$out.args"
printf '%s' "${DISABLE_AUTOUPDATER-unset}" > "$out.noupdate"
printf '%s' "${DUX_REPORT_TOKEN-unset}" > "$out.token"
previous=""
for word in "$@"; do
  if [ "$previous" = --settings ] && [ -f "$word" ]; then cat "$word" > "$out.file"; fi
  previous="$word"
done
touch "$out.done"
"#;

/// Their `--settings` in a file, holding a key that must stay off the command line.
const THEIR_FILE: &str = r#"{"model":"file","env":{"API_KEY":"sk-secret-1234"}}"#;

/// Their `--settings` as JSON.
const THEIR_JSON: &str = r#"{"model":"json"}"#;

/// What the person passes as their own `--settings`.
#[derive(Clone, Copy, Debug)]
enum Theirs {
    None,
    Json,
    File,
    Unreadable,
}

impl Theirs {
    const ALL: [Self; 4] = [Self::None, Self::Json, Self::File, Self::Unreadable];

    fn args(self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::Json => vec!["--settings".into(), THEIR_JSON.into()],
            Self::File => vec!["--settings".into(), "conf/s.json".into()],
            Self::Unreadable => vec!["--settings".into(), "missing.json".into()],
        }
    }
}

/// How the tab's conversation starts.
#[derive(Clone, Copy, Debug)]
enum Start {
    New,
    Reopen,
    ContinueOnce,
}

const REOPENED: &str = "7890f91e-577b-4040-a6d0-140cd8ec1ef3";

/// What one launch gave the stand-in, and the warnings it raised.
struct Received {
    args: Vec<String>,
    no_update: String,
    token: String,
    file: Option<Value>,
    warnings: usize,
}

/// Launch agent `s1`'s first tab on the stand-in in `dir` as `provider`, the
/// person's `args` being `--model opus` and `theirs`, and answer the plan's
/// start and what the stand-in received.
fn launch(dir: &Path, provider: &str, start: Start, theirs: Theirs) -> (TabStart, Received) {
    let agent = dir.join("agent");
    std::fs::create_dir_all(agent.join("conf")).expect("agent folder");
    std::fs::write(agent.join("conf/s.json"), THEIR_FILE).expect("their file");
    let stand_in = dir.join("claude");
    crate::conversation::test_scripts::write(&stand_in, STAND_IN);
    let binary = dir.join("dux");
    crate::conversation::test_scripts::write(&binary, "exit 0\n");

    let (mut engine, _tmp) = test_engine();
    let mut config = engine.config.providers.commands["claude"].clone();
    config.command = "sh".to_string();
    config.args = vec![
        stand_in.to_string_lossy().into_owned(),
        "--model".into(),
        "opus".into(),
    ];
    config.args.extend(theirs.args());
    config.resume_args = Some(vec!["--continue".to_string()]);
    config.cli = Some("claude".to_string());
    engine
        .config
        .providers
        .commands
        .insert(provider.to_string(), config);
    engine.know_provider_cli_for_tests(provider, KnownCli::Claude, "2.1.348");
    let mut session = sample_standalone_session("s1", &agent.to_string_lossy());
    session.provider = ProviderKind::new(provider);
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session.clone());
    let row = |conversation_id: Option<&str>, used, continue_once| TabConversation {
        tab_id: "s1-slot".into(),
        provider: provider.into(),
        cli: "claude".into(),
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

    let mut request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new(provider)),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let private_file = dir.join("dux-home/launch-files/claude-1-1.json");
    request.plan.hook_binary = Some(binary);
    request.plan.private_file = Some(private_file);
    let plan_start = request.plan.start.clone();
    let secret = request.plan.secret.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let mut warnings = 0;
    let client = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a launch answer")
        {
            WorkerEvent::AgentLaunchReady(ready) => break ready.client,
            WorkerEvent::AgentLaunchFailed(failed) => {
                panic!("the launch failed: {}", failed.message)
            }
            WorkerEvent::PollerStatus(_) => warnings += 1,
            _ => {}
        }
    };
    let record = dir.join("record");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    client.terminate();
    let read = |suffix: &str| std::fs::read_to_string(record.with_extension(suffix)).ok();
    let received = Received {
        args: read("args")
            .expect("the arguments")
            .lines()
            .map(str::to_string)
            .collect(),
        no_update: read("noupdate").expect("the variable"),
        token: read("token").expect("the token"),
        file: read("file").map(|text| serde_json::from_str(&text).expect("JSON")),
        warnings,
    };
    assert_eq!(received.token, secret, "the hooks' secret");
    (plan_start, received)
}

/// dux's settings for the stand-in dux in `dir`, merged into `theirs` when given.
fn settings(dir: &Path, theirs: Option<&str>) -> Value {
    let ours = super::dux_settings(&dir.join("dux"));
    let Some(theirs) = theirs else {
        return ours;
    };
    let mut merged: Value = serde_json::from_str(theirs).expect("JSON");
    merged["hooks"] = ours["hooks"].clone();
    merged
}

/// The arguments the stand-in should have got for `start` and `theirs`.
fn expected(dir: &Path, start: &TabStart, theirs: Theirs) -> (Vec<String>, Option<Value>) {
    let mut args = vec!["--model".to_string(), "opus".to_string()];
    if matches!(theirs, Theirs::Unreadable) {
        args.extend(theirs.args());
    }
    match start {
        TabStart::New(Some(id)) => args.extend(["--session-id".to_string(), id.to_string()]),
        TabStart::Reopen(id) => args.extend(["--resume".to_string(), id.to_string()]),
        TabStart::ContinueOnce => args.push("--continue".to_string()),
        other => panic!("not a tracked start: {other:?}"),
    }
    let private_file = dir.join("dux-home/launch-files/claude-1-1.json");
    let file = match theirs {
        Theirs::None => {
            args.extend(["--settings".to_string(), settings(dir, None).to_string()]);
            None
        }
        Theirs::Json => {
            args.extend([
                "--settings".to_string(),
                settings(dir, Some(THEIR_JSON)).to_string(),
            ]);
            None
        }
        Theirs::File => {
            args.extend([
                "--settings".to_string(),
                private_file.to_string_lossy().into_owned(),
            ]);
            Some(settings(dir, Some(THEIR_FILE)))
        }
        Theirs::Unreadable => None,
    };
    (args, file)
}

fn check(start: Start) {
    for theirs in Theirs::ALL {
        let dir = tempfile::tempdir().expect("dir");
        let (plan_start, received) = launch(dir.path(), "claude", start, theirs);
        match (start, &plan_start) {
            (Start::New, TabStart::New(Some(_)))
            | (Start::ContinueOnce, TabStart::ContinueOnce) => {}
            (Start::Reopen, TabStart::Reopen(id)) => {
                assert_eq!(id, &ConversationId::parse(REOPENED).expect("id"));
            }
            other => panic!("{other:?}"),
        }
        let (args, file) = expected(dir.path(), &plan_start, theirs);
        assert_eq!(received.args, args, "{start:?} with {theirs:?}");
        assert_eq!(received.file, file, "{start:?} with {theirs:?}");
        assert!(
            received.args.iter().all(|word| !word.contains("sk-secret")),
            "{start:?} with {theirs:?}: a key on the command line"
        );
        assert_eq!(received.no_update, "1", "{start:?} with {theirs:?}");
    }
}

#[test]
fn a_new_conversation_gets_its_id_and_duxs_hooks() {
    check(Start::New);
}

#[test]
fn a_reopened_conversation_gets_its_id_and_duxs_hooks() {
    check(Start::Reopen);
}

#[test]
fn a_conversation_from_before_continues_once_with_duxs_hooks() {
    check(Start::ContinueOnce);
}

#[test]
fn settings_dux_cannot_read_are_warned_about_once_per_provider_and_value() {
    let warnings = |provider: &str| {
        let dir = tempfile::tempdir().expect("dir");
        launch(dir.path(), provider, Start::New, Theirs::Unreadable)
            .1
            .warnings
    };
    assert_eq!(warnings("claude-warned"), 1);
    assert_eq!(warnings("claude-warned"), 0, "said once");
    assert_eq!(warnings("claude-warned-too"), 1, "another provider");
}
