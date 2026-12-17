//! Grok launches run through the launch worker, as dux runs them, with a
//! stand-in named `grok` that writes down the arguments and variables it got.
//! Where a file `old` is beside it, it refuses `--plugin-dir` as a Grok that
//! does not know the option does.
//!
//! Each runs in a process of its own whose `HOME` is a scratch folder, which
//! that process chooses as its launches' home, so the plugin folder dux writes
//! there is the one a real launch writes.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::TabStart;
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in: refuses `--plugin-dir` when `old` is beside it, else writes
/// each argument it got and its variables, and stays until it is ended.
const STAND_IN: &str = r#"if [ -e "$(dirname "$0")/old" ]; then
  for word in "$@"; do
    case "$word" in
      --plugin-dir|--plugin-dir=*)
        echo "error: unexpected argument '--plugin-dir' found" >&2
        exit 2 ;;
    esac
  done
fi
out="$(dirname "$0")/record"
for word in "$@"; do printf '%s\n' "$word"; done > "$out.args"
env > "$out.env"
touch "$out.done"
sleep 30
"#;

/// The variable that tells the process of its own which launches to run.
const CHILD_ENV: &str = "DUX_TEST_GROK_LAUNCH";

/// The variable that names the scratch folder of the process of its own.
const DIR_ENV: &str = "DUX_TEST_GROK_DIR";

/// An engine whose `grok` provider runs the stand-in written in `dir` with the
/// person's `args` being `--model grok-4`, and its agent `s1` in `dir/agent`.
fn engine_in(dir: &Path) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    engine_with(dir, &[])
}

/// [`engine_in`] with `theirs` after the person's other arguments.
fn engine_with(
    dir: &Path,
    theirs: &[&str],
) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let agent = dir.join("agent");
    std::fs::create_dir_all(&agent).expect("agent folder");
    let stand_in = dir.join("grok");
    crate::conversation::test_scripts::write(&stand_in, STAND_IN);
    let (mut engine, tmp) = test_engine();
    let mut config = engine.config.providers.commands["grok"].clone();
    config.command = "sh".to_string();
    config.args = vec![
        stand_in.to_string_lossy().into_owned(),
        "--model".into(),
        "grok-4".into(),
    ];
    config
        .args
        .extend(theirs.iter().map(|arg| (*arg).to_string()));
    config.cli = Some("grok".to_string());
    engine
        .config
        .providers
        .commands
        .insert("grok".to_string(), config);
    engine.know_provider_cli_for_tests("grok", crate::known_cli::grok::CLI, "2.0.21");
    let mut session = sample_standalone_session("s1", &agent.to_string_lossy());
    session.provider = ProviderKind::new("grok");
    engine
        .session_store
        .create_session(&session)
        .expect("persist the agent");
    engine.sessions.push(session);
    (engine, tmp)
}

fn forget_records(dir: &Path) {
    for stale in ["args", "env", "done"] {
        let _ = std::fs::remove_file(dir.join(format!("record.{stale}")));
    }
}

/// What the stand-in in `dir` got: its arguments and its variables.
fn received(dir: &Path) -> (Vec<String>, Vec<(String, String)>) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    let read = |suffix: &str| {
        std::fs::read_to_string(dir.join(format!("record.{suffix}"))).expect("a record")
    };
    let args = read("args").lines().map(str::to_string).collect();
    let env = read("env")
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    (args, env)
}

/// The first tab's launch request of `engine`'s agent `s1`.
fn request(engine: &crate::engine::Engine) -> crate::worker::AgentLaunchRequest {
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("grok")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    )
}

/// The next launch of `engine` that came up, or `None` when none comes within
/// a few seconds.
fn next_launch(engine: &crate::engine::Engine) -> Option<Box<crate::worker::AgentLaunchReadyData>> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match engine.worker_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(WorkerEvent::AgentLaunchReady(ready)) => return Some(ready),
            Ok(WorkerEvent::AgentLaunchFailed(failed)) => {
                panic!("the launch failed: {}", failed.message)
            }
            Ok(_) | Err(_) => {}
        }
    }
    None
}

/// dux's arguments after the person's for `start`, with the plugin folder
/// `plugin` last when given.
fn expected(start: &TabStart, plugin: Option<&Path>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), "grok-4".to_string()];
    match start {
        TabStart::New(Some(id)) => args.extend(["--session-id".to_string(), id.to_string()]),
        TabStart::Reopen(id) => args.extend(["--resume".to_string(), id.to_string()]),
        other => panic!("not a start this test makes: {other:?}"),
    }
    if let Some(plugin) = plugin {
        args.extend([
            "--plugin-dir".to_string(),
            plugin.to_string_lossy().into_owned(),
        ]);
    }
    args
}

/// A new conversation gets its id, dux's plugin folder and dux's variables,
/// and never `GROK_FOLDER_TRUST`.
fn check_new(dir: &Path, home: &Path) {
    let (engine, _tmp) = engine_in(dir);
    let request = request(&engine);
    let start = request.plan.start.clone();
    assert!(matches!(start, TabStart::New(Some(_))), "{start:?}");
    let variables = request.plan.env.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let client = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a launch answer")
        {
            WorkerEvent::AgentLaunchReady(ready) => break ready.client,
            WorkerEvent::AgentLaunchFailed(failed) => panic!("{}", failed.message),
            _ => {}
        }
    };
    let (args, env) = received(dir);
    client.terminate();
    let plugin = crate::conversation::launcher::reporters_dir(home).join(super::PLUGIN_FOLDER);
    assert_eq!(args, expected(&start, Some(&plugin)));
    for (name, value) in &variables {
        assert_eq!(
            env.iter()
                .rev()
                .find(|(got, _)| got == name)
                .map(|(_, v)| v),
            Some(value),
            "{name}"
        );
    }
    assert!(
        variables
            .iter()
            .any(|(name, value)| name == "GROK_DISABLE_AUTOUPDATER" && value == "1")
    );
    assert!(
        variables
            .iter()
            .any(|(name, _)| name == crate::conversation::report::TOKEN_VARIABLE)
    );
    assert!(
        !env.iter().any(|(name, _)| name == "GROK_FOLDER_TRUST"),
        "dux never answers Grok's trust question"
    );
}

/// A reopened conversation and a "continue once" get dux's plugin folder too:
/// Grok loads the hooks of a conversation started with `/new` only from the
/// folder given at that launch.
fn check_reopen_and_continue(dir: &Path, home: &Path) {
    let row = |conversation_id: Option<&str>, used, continue_once| TabConversation {
        tab_id: "s1-slot".into(),
        provider: "grok".into(),
        cli: "grok".into(),
        conversation_id: conversation_id.map(str::to_string),
        used,
        continue_once,
    };
    for seeded in [
        row(Some("0f6d5c4b-3a29-4d18-9e07-6f5e4d3c2b1a"), true, false),
        row(None, false, true),
    ] {
        forget_records(dir);
        let (engine, _tmp) = engine_in(dir);
        engine
            .session_store
            .put_tab_conversation(&seeded)
            .expect("seed");
        let request = request(&engine);
        let start = request.plan.start.clone();
        assert!(
            matches!(start, TabStart::Reopen(_) | TabStart::ContinueOnce),
            "{start:?}"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
        match rx.recv_timeout(Duration::from_secs(10)).expect("an answer") {
            WorkerEvent::AgentLaunchReady(ready) => {
                let (args, _) = received(dir);
                ready.client.terminate();
                let plugin = crate::conversation::launcher::reporters_dir(home)
                    .join(super::PLUGIN_FOLDER)
                    .to_string_lossy()
                    .into_owned();
                assert!(
                    args.windows(2)
                        .any(|pair| pair[0] == "--plugin-dir" && pair[1] == plugin),
                    "{start:?}: {args:?}"
                );
            }
            WorkerEvent::AgentLaunchFailed(failed) => panic!("{}", failed.message),
            other => panic!("{other:?}"),
        }
    }
}

/// A Grok that does not know `--plugin-dir` refuses it: the tab starts the
/// same conversation again without it, and later launches leave it out.
fn check_old(dir: &Path) {
    std::fs::write(dir.join("old"), "").expect("an old Grok");
    let (mut engine, _tmp) = engine_in(dir);
    let first_request = request(&engine);
    let first = first_request.plan.start.clone();
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(first_request),
        })
        .expect("dispatched");
    let ready = next_launch(&engine).expect("the first run starts");
    let _ = engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
    let tab = TabId::new("s1-slot");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine
        .providers
        .get_mut(&tab)
        .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
    {
        assert!(Instant::now() < deadline, "the first run never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    let (pruned, logged) = crate::logger::capture_for_test(|| {
        engine
            .prune_exited_ptys()
            .into_iter()
            .find(|pruned| pruned.id == "s1-slot")
    });
    assert_eq!(
        pruned, None,
        "the surfaces hear nothing of the run that ended"
    );
    let refused = "Grok refused dux's plugin folder, because this Grok does not know \
        --plugin-dir. Until dux restarts, Grok tabs start without it. dux still follows each \
        tab's conversation through Grok's list of open conversations, which misses only a return \
        to a conversation the same Grok still has open: the tab then keeps the conversation it \
        left.";
    assert_eq!(
        logged.iter().filter(|line| line.contains(refused)).count(),
        1,
        "{logged:?}"
    );
    assert_eq!(
        engine
            .unsaid_notices()
            .iter()
            .map(|status| status.message.as_str())
            .collect::<Vec<_>>(),
        [refused],
        "said once"
    );
    let again = next_launch(&engine).expect("the tab starts again");
    assert_eq!(again.request.plan.start, first, "the same conversation");
    assert!(
        engine.provider_is_tracked(&ProviderKind::new("grok")),
        "still tracked"
    );
    let (args, _) = received(dir);
    assert_eq!(args, expected(&first, None));
    again.client.terminate();
    assert!(engine.tab_run_verdict("s1-slot").is_none(), "no card");
    engine.providers.clear();

    // The next launch leaves the folder out at once.
    forget_records(dir);
    let (engine, _tmp) = engine_in(dir);
    let later = request(&engine);
    let start = later.plan.start.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(later, &tx, &engine.spawn_gate());
    match rx.recv_timeout(Duration::from_secs(10)).expect("an answer") {
        WorkerEvent::AgentLaunchReady(ready) => {
            let (args, _) = received(dir);
            ready.client.terminate();
            assert_eq!(args, expected(&start, None));
        }
        WorkerEvent::AgentLaunchFailed(failed) => panic!("{}", failed.message),
        other => panic!("{other:?}"),
    }
}

/// A plugin folder dux cannot use: the launch starts without it and says why once,
/// and Grok stays tracked through its list.
fn check_unusable(dir: &Path, home: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let reporters = crate::conversation::launcher::reporters_dir(home);
    std::fs::create_dir_all(&reporters).expect("the reporters folder");
    std::fs::set_permissions(&reporters, std::fs::Permissions::from_mode(0o770))
        .expect("open it to the group");
    let shown = reporters.to_string_lossy().into_owned();
    let notice = format!(
        "Grok starts without dux's plugin folder, because others than its owner can write to \
         {shown}. Until dux restarts, Grok tabs start without it. dux still follows each tab's \
         conversation through Grok's list of open conversations, which misses only a return to a \
         conversation the same Grok still has open: the tab then keeps the conversation it left. \
         Remove {shown} and restart dux to use the folder again."
    );
    for said in [
        vec![("without_duxs_options:grok".to_string(), notice)],
        Vec::new(),
    ] {
        forget_records(dir);
        let (engine, _tmp) = engine_in(dir);
        let request = request(&engine);
        let start = request.plan.start.clone();
        assert!(
            matches!(start, TabStart::New(Some(_))),
            "{start:?}: tracked"
        );
        let (tx, rx) = std::sync::mpsc::channel();
        crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
        let mut warned = Vec::new();
        let client = loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("an answer") {
                WorkerEvent::AgentLaunchReady(ready) => break ready.client,
                WorkerEvent::AgentLaunchFailed(failed) => panic!("{}", failed.message),
                WorkerEvent::WarnThisRun { name, sentence } => {
                    warned.push((name, sentence.plain()));
                }
                _ => {}
            }
        };
        let (args, _) = received(dir);
        client.terminate();
        assert_eq!(args, expected(&start, None));
        assert_eq!(warned, said);
    }
}

/// A Grok that does not know `--plugin-dir` refuses the person's own: the run
/// ends with Grok's words on its card, nothing starts again, and dux still
/// passes its folder.
fn check_their_old(dir: &Path) {
    std::fs::write(dir.join("old"), "").expect("an old Grok");
    let (mut engine, _tmp) = engine_with(dir, &["--plugin-dir=/their/plugins"]);
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request(&engine)),
        })
        .expect("dispatched");
    let ready = next_launch(&engine).expect("the first run starts");
    let _ = engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
    let tab = TabId::new("s1-slot");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !engine
        .providers
        .get_mut(&tab)
        .is_some_and(|client| client.is_exited() && client.try_wait().is_some())
    {
        assert!(Instant::now() < deadline, "the run never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    let pruned = engine
        .prune_exited_ptys()
        .into_iter()
        .find(|pruned| pruned.id == "s1-slot");
    assert!(pruned.is_some(), "the surfaces are told the run ended");
    assert!(next_launch(&engine).is_none(), "nothing starts again");
    let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
    assert!(
        verdict
            .excerpt
            .iter()
            .any(|line| line.contains("unexpected argument '--plugin-dir'")),
        "Grok's words: {:?}",
        verdict.excerpt
    );
    assert!(
        super::PLUGIN.may_leave_out(&[]),
        "dux still passes its folder"
    );
}

/// A launch while dux runs inside tmux: Grok gets neither of tmux's variables,
/// so it asks its terminal for program status, and keeps its terminal's name.
fn check_under_tmux(dir: &Path) {
    let (engine, _tmp) = engine_in(dir);
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request(&engine), &tx, &engine.spawn_gate());
    let client = loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("an answer") {
            WorkerEvent::AgentLaunchReady(ready) => break ready.client,
            WorkerEvent::AgentLaunchFailed(failed) => panic!("{}", failed.message),
            _ => {}
        }
    };
    let (_, env) = received(dir);
    client.terminate();
    let got = |name: &str| {
        env.iter()
            .find(|(got, _)| got == name)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(got("TMUX"), None);
    assert_eq!(got("TMUX_PANE"), None);
    assert_eq!(got("TERM_PROGRAM"), Some("tmux"));
    assert!(got("TERM").is_some(), "{env:?}");
}

/// The scratch folder and home of the process of its own; `None` outside it.
fn child_dir() -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os(DIR_ENV)?);
    let home = home::home_dir().expect("a home");
    crate::conversation::launcher::test_home::choose(&home);
    Some((dir, home))
}

/// Run only by the tests below, in a process of its own whose `HOME` they chose.
#[test]
#[ignore = "helper process for the Grok launch tests"]
fn launch_grok_in_a_home_of_its_own() {
    let Some((dir, home)) = child_dir() else {
        return;
    };
    match std::env::var(CHILD_ENV).as_deref() {
        Ok("new") => check_new(&dir, &home),
        Ok("reopen") => check_reopen_and_continue(&dir, &home),
        Ok("old") => check_old(&dir),
        Ok("their-old") => check_their_old(&dir),
        Ok("unusable") => check_unusable(&dir, &home),
        Ok("tmux") => check_under_tmux(&dir),
        other => panic!("no launch named: {other:?}"),
    }
}

/// Run [`launch_grok_in_a_home_of_its_own`] for `which` in a process whose
/// home is a scratch folder.
fn in_a_home_of_its_own(which: &str) {
    in_a_home_of_its_own_with(which, &[]);
}

/// [`in_a_home_of_its_own`], the process also getting `env`.
fn in_a_home_of_its_own_with(which: &str, env: &[(&str, &str)]) {
    let dir = tempfile::tempdir().expect("dir");
    let home = dir.path().join("home");
    std::fs::create_dir(&home).expect("home");
    let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "known_cli::grok::launch_tests::launch_grok_in_a_home_of_its_own",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, which)
        .env(DIR_ENV, dir.path())
        .env("HOME", &home)
        .envs(env.iter().copied())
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
fn a_new_conversation_gets_its_id_duxs_plugin_and_no_trust_answer() {
    in_a_home_of_its_own("new");
}

#[test]
fn a_reopen_and_a_continue_once_get_duxs_plugin_folder() {
    in_a_home_of_its_own("reopen");
}

#[test]
fn a_grok_that_refuses_the_plugin_folder_starts_again_without_it_and_the_next_launch_leaves_it_out()
{
    in_a_home_of_its_own("old");
}

#[test]
fn a_plugin_folder_that_cannot_be_used_is_said_once_and_grok_stays_tracked() {
    in_a_home_of_its_own("unusable");
}

#[test]
fn a_refusal_of_the_persons_own_plugin_folder_ends_with_groks_words_and_starts_nothing_again() {
    in_a_home_of_its_own("their-old");
}

#[test]
fn grok_under_tmux_gets_neither_of_tmuxs_variables_and_keeps_its_terminals_name() {
    in_a_home_of_its_own_with(
        "tmux",
        &[
            ("TMUX", "/tmp/tmux-1000/default,4242,0"),
            ("TMUX_PANE", "%3"),
            ("TERM_PROGRAM", "tmux"),
        ],
    );
}
