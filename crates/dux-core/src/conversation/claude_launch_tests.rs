//! Claude launches run through the launch worker, as dux runs them, with a
//! stand-in named `claude` that writes down the arguments and variables it got
//! and runs the `SessionStart` hook of the last `--plugin-dir` it got, as
//! Claude does, through a shell.
//!
//! Each runs in a process of its own whose `HOME` is a scratch folder, so the
//! plugin folder dux writes there is the one a real launch writes, and this
//! dux's path is recorded as start-up records it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::{ConversationId, KnownCli, TabStart};
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in: answers a version like Claude, then writes each argument it
/// got, the variables dux sets, and its own process id, runs the hook, and
/// stays until it is ended.
const STAND_IN: &str = r#"case "$1" in --version) echo "2.1.348 (Claude Code)"; exit 0 ;; esac
out="$(dirname "$0")/record"
for word in "$@"; do printf '%s\n' "$word"; done > "$out.args"
printf '%s' "${DISABLE_AUTOUPDATER-unset}" > "$out.noupdate"
printf '%s' "${DUX_REPORT_TOKEN-unset}" > "$out.token"
printf '%s' "${DUX_REPORT_BIN-unset}" > "$out.bin"
echo $$ > "$out.pid"
plugin=""
previous=""
for word in "$@"; do
  if [ "$previous" = --plugin-dir ]; then plugin="$word"; fi
  previous="$word"
done
if [ -n "$plugin" ]; then
  command=$(sed -n 's/^ *"command": "\(.*\)",$/\1/p' "$plugin/hooks/hooks.json" | head -n 1)
  echo '{}' | sh -c "$command" > "$out.hook"
fi
touch "$out.done"
sleep 30
"#;

/// This dux as the hook reaches it: writes its parent and its arguments.
const DUX: &str = r#"echo "$PPID $*" > "$(dirname "$0")/record.helper"
"#;

/// The variable that tells the process of its own which launches to run.
const CHILD_ENV: &str = "DUX_TEST_CLAUDE_LAUNCH";

/// The variable that names the scratch folder of the process of its own.
const DIR_ENV: &str = "DUX_TEST_CLAUDE_DIR";

/// Whether the person passes their own `--settings` and `--plugin-dir`.
#[derive(Clone, Copy, Debug)]
enum Theirs {
    None,
    Own,
}

impl Theirs {
    fn args(self) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::Own => [
                "--settings",
                "~/mine/settings.json",
                "--plugin-dir=~/mine/plugins",
                "--settings",
                r#"{"model":"json"}"#,
            ]
            .map(str::to_string)
            .to_vec(),
        }
    }
}

/// How the tab's conversation starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
    New,
    Reopen,
    ContinueOnce,
}

impl Start {
    fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Reopen => "reopen",
            Self::ContinueOnce => "continue",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [Self::New, Self::Reopen, Self::ContinueOnce]
            .into_iter()
            .find(|start| start.name() == name)
    }
}

const REOPENED: &str = "7890f91e-577b-4040-a6d0-140cd8ec1ef3";

/// What one launch gave the stand-in.
struct Received {
    args: Vec<String>,
    no_update: String,
    token: String,
    bin: String,
    /// The stand-in's process id.
    pid: u32,
    /// What dux's helper got from the hook: its parent and its arguments.
    helper: Option<String>,
    /// Whether the stand-in's process is in the session of the tab's terminal.
    in_tab_session: bool,
}

/// An engine whose `claude` provider runs the stand-in at `stand_in` with
/// the person's `args` being `--model opus` and `theirs`, and its agent `s1`
/// in `agent`, whose first tab's record makes its next start `start`.
fn engine_for(
    stand_in: &Path,
    agent: &Path,
    start: Start,
    theirs: Theirs,
) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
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
        .insert("claude".to_string(), config);
    engine.know_provider_cli_for_tests("claude", KnownCli::Claude, "2.1.348");
    let mut session = sample_standalone_session("s1", &agent.to_string_lossy());
    session.provider = ProviderKind::new("claude");
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session);
    let row = |conversation_id: Option<&str>, used, continue_once| TabConversation {
        tab_id: "s1-slot".into(),
        provider: "claude".into(),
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
    (engine, tmp)
}

/// Launch agent `s1`'s first tab on the stand-in in `dir` as a real launch
/// does, the person's `args` being `--model opus` and `theirs`, and answer the
/// plan's start and what the stand-in received.
fn launch(dir: &Path, start: Start, theirs: Theirs) -> (TabStart, Received) {
    for stale in [
        "args", "noupdate", "token", "bin", "pid", "hook", "helper", "done",
    ] {
        let _ = std::fs::remove_file(dir.join(format!("record.{stale}")));
    }
    let agent = dir.join("agent");
    std::fs::create_dir_all(&agent).expect("agent folder");
    let stand_in = dir.join("claude");
    crate::conversation::test_scripts::write(&stand_in, STAND_IN);
    let (engine, _tmp) = engine_for(&stand_in, &agent, start, theirs);
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("claude")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let plan_start = request.plan.start.clone();
    let secret = request.plan.secret.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let client = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a launch answer")
        {
            WorkerEvent::AgentLaunchReady(ready) => break ready.client,
            WorkerEvent::AgentLaunchFailed(failed) => {
                panic!("the launch failed: {}", failed.message)
            }
            _ => {}
        }
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    let read = |suffix: &str| std::fs::read_to_string(dir.join(format!("record.{suffix}"))).ok();
    let pid: u32 = read("pid")
        .and_then(|text| text.trim().parse().ok())
        .expect("the stand-in's pid");
    let in_tab_session = client
        .process_session()
        .is_some_and(|session| crate::conversation::process_session_of(pid) == Some(session.sid));
    client.terminate();
    let received = Received {
        args: read("args")
            .expect("the arguments")
            .lines()
            .map(str::to_string)
            .collect(),
        no_update: read("noupdate").expect("the variable"),
        token: read("token").expect("the token"),
        bin: read("bin").expect("this dux"),
        pid,
        helper: read("helper").map(|text| text.trim_end().to_string()),
        in_tab_session,
    };
    assert_eq!(received.token, secret, "the hooks' secret");
    (plan_start, received)
}

/// The arguments the stand-in should have got for `start` and `theirs`, with
/// dux's plugin folder `plugin` last when given.
fn expected(start: &TabStart, theirs: Theirs, plugin: Option<&Path>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), "opus".to_string()];
    args.extend(theirs.args());
    match start {
        TabStart::New(Some(id)) => args.extend(["--session-id".to_string(), id.to_string()]),
        TabStart::Reopen(id) => args.extend(["--resume".to_string(), id.to_string()]),
        TabStart::ContinueOnce => args.push("--continue".to_string()),
        other => panic!("not a tracked start: {other:?}"),
    }
    if let Some(plugin) = plugin {
        args.extend([
            "--plugin-dir".to_string(),
            plugin.to_string_lossy().into_owned(),
        ]);
    }
    args
}

/// The scratch folder and home of the process of its own; `None` outside it.
fn child_dir() -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os(DIR_ENV)?);
    let home = home::home_dir().expect("a home");
    Some((dir, home))
}

/// The launches of `start`, each with and without the person's own
/// `--settings` and `--plugin-dir`.
fn check(start: Start, dir: &Path, home: &Path) {
    let dux = dir.join("dux");
    let plugin = crate::conversation::launcher::reporters_dir(home).join(super::PLUGIN_FOLDER);
    for theirs in [Theirs::None, Theirs::Own] {
        let (plan_start, received) = launch(dir, start, theirs);
        match (start, &plan_start) {
            (Start::New, TabStart::New(Some(_)))
            | (Start::ContinueOnce, TabStart::ContinueOnce) => {}
            (Start::Reopen, TabStart::Reopen(id)) => {
                assert_eq!(id, &ConversationId::parse(REOPENED).expect("id"));
            }
            other => panic!("{other:?}"),
        }
        let case = format!("{start:?} with {theirs:?}");
        assert_eq!(
            received.args,
            expected(&plan_start, theirs, Some(&plugin)),
            "{case}"
        );
        assert_eq!(received.no_update, "1", "{case}");
        assert_eq!(received.bin, dux.to_string_lossy(), "{case}");
        assert_eq!(
            received.helper,
            Some(format!("{} report-conversation claude", received.pid)),
            "{case}: the helper names the stand-in's own process"
        );
        assert!(
            received.in_tab_session,
            "{case}: the named process is in the tab's session"
        );
    }
}

/// The launches of the process of its own whose plugin folder cannot be used.
fn check_unusable(dir: &Path, home: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let reporters = crate::conversation::launcher::reporters_dir(home);
    std::fs::create_dir_all(&reporters).expect("the reporters folder");
    std::fs::set_permissions(&reporters, std::fs::Permissions::from_mode(0o770))
        .expect("open it to the group");
    let ((first, second), logged) = crate::logger::capture_for_test(|| {
        (
            launch(dir, Start::New, Theirs::Own),
            launch(dir, Start::New, Theirs::Own),
        )
    });
    for (start, received) in [first, second] {
        assert_eq!(received.args, expected(&start, Theirs::Own, None));
        assert_eq!(received.helper, None, "no hook runs");
    }
    let said: Vec<_> = logged
        .iter()
        .filter(|line| line.contains("without dux's hooks"))
        .collect();
    assert_eq!(said.len(), 1, "{logged:?}");
    assert!(
        said[0].contains(&reporters.to_string_lossy().into_owned()),
        "{said:?}"
    );
}

/// Run only by the tests below, in a process of its own whose `HOME` they chose.
#[test]
#[ignore = "helper process for the Claude launch tests"]
fn launch_claude_in_a_home_of_its_own() {
    let Some((dir, home)) = child_dir() else {
        return;
    };
    let dux = dir.join("dux");
    crate::conversation::test_scripts::write(&dux, DUX);
    crate::conversation::report::set_report_binary(dux);
    match std::env::var(CHILD_ENV).as_deref() {
        Ok("unusable") => check_unusable(&dir, &home),
        Ok(name) => check(Start::parse(name).expect("a start"), &dir, &home),
        Err(err) => panic!("no launch named: {err}"),
    }
}

/// Run [`launch_claude_in_a_home_of_its_own`] for `which` in a process whose
/// home is a scratch folder.
fn in_a_home_of_its_own(which: &str) {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).expect("home");
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "conversation::claude::launch_tests::launch_claude_in_a_home_of_its_own",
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
fn a_new_conversation_gets_its_id_and_duxs_plugin() {
    in_a_home_of_its_own(Start::New.name());
}

#[test]
fn a_reopened_conversation_gets_its_id_and_duxs_plugin() {
    in_a_home_of_its_own(Start::Reopen.name());
}

#[test]
fn a_conversation_from_before_continues_once_with_duxs_plugin() {
    in_a_home_of_its_own(Start::ContinueOnce.name());
}

#[test]
fn a_launch_goes_on_without_duxs_hooks_when_the_folder_cannot_be_used_and_says_why_once() {
    in_a_home_of_its_own("unusable");
}
