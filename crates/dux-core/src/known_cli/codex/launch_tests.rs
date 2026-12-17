//! Codex launches run through the launch worker, as dux runs them, with a
//! stand-in for Codex run by `sh` that writes down the arguments and dux's
//! variables it got. The hook's definition names the report launcher under `HOME`, so the
//! launches run in a child test process whose `HOME` is a folder of its own.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::conversation::TabStart;
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in, run as `sh -c STAND_IN -m o4 …`: `sh` takes `-m` as `$0`,
/// so it writes `$0` and each argument after it to `record.args`, then dux's
/// report variables to `record.env`, in the folder it is started in.
const STAND_IN: &str = r#"printf '%s\n' "$0" > record.args
for word in "$@"; do printf '%s\n' "$word"; done >> record.args
env | grep '^DUX_REPORT_' | sort > record.env
touch record.done
"#;

const REOPENED: &str = "01a27d29-197b-7ae1-a1cf-7b80a4684873";

const DUX_ARGS: [&str; 5] = [
    "--no-daemon",
    "-c",
    "check_for_update_on_startup=false",
    "-c",
    r#"tui.terminal_title=["thread-id","thread-title"]"#,
];

/// How the tab's conversation starts.
#[derive(Clone, Copy, Debug)]
enum Start {
    New,
    Reopen,
    ContinueOnce,
}

/// Whether dux passes its hook.
#[derive(Clone, Copy, Debug)]
enum Hook {
    On,
    Off,
    TheirOwn,
}

/// Who sets Codex's notification condition.
#[derive(Clone, Copy, Debug)]
enum Notices {
    /// dux, because the person does not.
    Ours,
    /// The person, with a `-c` of their own.
    Theirs,
    /// The person, in Codex's `config.toml`.
    InTheirConfig,
}

/// The person's own notification condition.
const THEIR_NOTICES: &str = r#"tui.notification_condition="never""#;

/// What one launch gave the stand-in.
struct Received {
    args: Vec<String>,
    env: Vec<String>,
}

/// Set the notification condition as `notices` says: in the person's `args`, or in
/// Codex's `config.toml` under `HOME`, whose path it answers.
fn set_notices(args: &mut Vec<String>, notices: Notices) -> Option<std::path::PathBuf> {
    match notices {
        Notices::Ours => None,
        Notices::Theirs => {
            args.extend(["-c".into(), THEIR_NOTICES.into()]);
            None
        }
        Notices::InTheirConfig => {
            let codex = home::home_dir().expect("the test's home").join(".codex");
            std::fs::create_dir_all(&codex).expect("folder");
            let config = codex.join("config.toml");
            std::fs::write(&config, "[tui]\nnotification_condition = \"never\"\n")
                .expect("their config");
            Some(config)
        }
    }
}

/// Launch agent `s1`'s first tab on the stand-in in `dir`, and answer the
/// plan's start, its variables and what the stand-in received.
fn launch(
    dir: &Path,
    start: Start,
    hook: Hook,
    notices: Notices,
) -> (TabStart, Vec<String>, Received) {
    let agent = dir.join("agent");
    std::fs::create_dir_all(&agent).expect("agent folder");

    let (mut engine, _tmp) = test_engine();
    let mut config = engine.config.providers.commands["codex"].clone();
    config.command = "sh".to_string();
    config.args = vec!["-c".into(), STAND_IN.into(), "-m".into(), "o4".into()];
    config.cli = Some("codex".to_string());
    match hook {
        Hook::On => config.approval_hook = Some(true),
        Hook::Off => config.approval_hook = Some(false),
        Hook::TheirOwn => config.args.extend(["-c".into(), "hooks.Stop=[]".into()]),
    }
    let codex_config = set_notices(&mut config.args, notices);
    engine
        .config
        .providers
        .commands
        .insert("codex".to_string(), config);
    engine.know_provider_cli_for_tests("codex", crate::known_cli::codex::CLI, "0.177.4");
    let session = sample_standalone_session("s1", &agent.to_string_lossy());
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session.clone());
    let row = |conversation_id: Option<&str>, used, continue_once| TabConversation {
        tab_id: "s1-slot".into(),
        provider: "codex".into(),
        cli: "codex".into(),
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

    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("codex")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let plan_start = request.plan.start.clone();
    let mut env: Vec<String> = request
        .plan
        .env
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    env.sort();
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
    while !agent.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    client.terminate();
    if let Some(codex_config) = codex_config {
        std::fs::remove_file(codex_config).expect("their config");
    }
    let read = |suffix: &str| {
        std::fs::read_to_string(agent.join(format!("record.{suffix}")))
            .expect("the record")
            .lines()
            .map(str::to_string)
            .collect()
    };
    (
        plan_start,
        env,
        Received {
            args: read("args"),
            env: read("env"),
        },
    )
}

/// The arguments the stand-in should have got: the person's, then dux's.
fn expected(start: &TabStart, hook: Hook, notices: Notices, hook_definition: &str) -> Vec<String> {
    let mut args = vec!["-m".to_string(), "o4".to_string()];
    if let Hook::TheirOwn = hook {
        args.extend(["-c".to_string(), "hooks.Stop=[]".to_string()]);
    }
    match notices {
        Notices::Theirs => args.extend(["-c".to_string(), THEIR_NOTICES.to_string()]),
        Notices::Ours | Notices::InTheirConfig => {}
    }
    if let Hook::On = hook {
        args.extend(["-c".to_string(), hook_definition.to_string()]);
    }
    match notices {
        Notices::Ours => args.extend([
            "-c".to_string(),
            r#"tui.notification_condition="always""#.to_string(),
        ]),
        Notices::Theirs | Notices::InTheirConfig => {}
    }
    args.extend(DUX_ARGS.iter().map(|arg| (*arg).to_string()));
    match start {
        TabStart::New(None) => {}
        TabStart::Reopen(id) => args.extend(["resume".to_string(), id.to_string()]),
        TabStart::ContinueOnce => args.extend(["resume".to_string(), "--last".to_string()]),
        other => panic!("not a Codex start: {other:?}"),
    }
    args
}

const CHILD_ENV: &str = "DUX_TEST_CODEX_LAUNCH_HOME";

/// Run only by `every_codex_start_gets_duxs_arguments_and_the_hook_as_set`, in
/// a process of its own whose `HOME` it chose.
#[test]
#[ignore = "helper process for every_codex_start_gets_duxs_arguments_and_the_hook_as_set"]
fn launch_codex_for_every_start_and_hook() {
    let Some(home) = std::env::var_os(CHILD_ENV) else {
        return;
    };
    assert_eq!(
        home::home_dir().as_deref(),
        Some(Path::new(&home)),
        "this test writes a Codex config under HOME, so HOME must be the folder it was given"
    );
    crate::conversation::launcher::test_home::choose(Path::new(&home));
    let launcher = crate::conversation::launcher::launcher_path(Path::new(&home));
    let definition = super::hook_definition(&launcher).expect("the definition");
    let starts = [Start::New, Start::Reopen, Start::ContinueOnce];
    let hooks = [Hook::On, Hook::Off, Hook::TheirOwn];
    for (start, hook, notices) in starts
        .into_iter()
        .flat_map(|start| hooks.map(|hook| (start, hook)))
        .flat_map(|(start, hook)| {
            [Notices::Ours, Notices::Theirs, Notices::InTheirConfig].map(|n| (start, hook, n))
        })
    {
        let dir = tempfile::tempdir().expect("dir");
        let (plan_start, env, received) = launch(dir.path(), start, hook, notices);
        match (start, &plan_start) {
            (Start::New, TabStart::New(None))
            | (Start::Reopen, TabStart::Reopen(_))
            | (Start::ContinueOnce, TabStart::ContinueOnce) => {}
            other => panic!("{other:?}"),
        }
        assert_eq!(
            received.args,
            expected(&plan_start, hook, notices, &definition),
            "{start:?} with the hook {hook:?} and {notices:?} notices"
        );
        assert_eq!(received.env, env, "{start:?} with the hook {hook:?}");
        assert!(
            env.iter().any(|line| line.starts_with("DUX_REPORT_TOKEN=")),
            "{env:?}"
        );
    }
}

#[test]
fn every_codex_start_gets_duxs_arguments_and_the_hook_as_set() {
    let home = tempfile::tempdir().expect("home");
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "known_cli::codex::launch_tests::launch_codex_for_every_start_and_hook",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, home.path())
        .env("HOME", home.path())
        .env_remove("CODEX_HOME")
        .output()
        .expect("run the child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
