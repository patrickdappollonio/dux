//! Claude launches run through the launch worker, as dux runs them, with a
//! stand-in named `claude` that writes down the arguments and variables it got
//! and runs the `SessionStart` hook of the last `--plugin-dir` it got, as
//! Claude does, through a shell. Where a file `managed` is beside it, it
//! refuses `--plugin-dir` and `--agents` as Claude does under managed settings
//! that turn on `disableSideloadFlags`.
//!
//! Each runs in a process of its own whose `HOME` is a scratch folder, which
//! that process chooses as its launches' home, so the plugin folder dux writes
//! there is the one a real launch writes, and this dux's path is recorded as
//! start-up records it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::{ConversationId, TabStart};
use crate::engine::test_support::{sample_standalone_session, test_engine};
use crate::ids::TabId;
use crate::known_cli::KnownCli;
use crate::model::{ConversationStart, ProviderKind};
use crate::storage::TabConversation;
use crate::worker::WorkerEvent;

/// The stand-in: answers a version like Claude, then writes each argument it
/// got, the variables dux sets, and its own process id, runs the hook, and
/// stays until it is ended.
const STAND_IN: &str = r#"case "$1" in --version) echo "2.1.348 (Claude Code)"; exit 0 ;; esac
if [ -e "$(dirname "$0")/managed" ]; then
  for word in "$@"; do
    case "$word" in
      --plugin-dir|--plugin-dir=*|--agents|--agents=*)
        echo "Error: ${word%%=*} is disabled by your organization's managed settings (disableSideloadFlags)"
        exit 1 ;;
    esac
  done
fi
out="$(dirname "$0")/record"
for word in "$@"; do printf '%s\n' "$word"; done > "$out.args"
env > "$out.env"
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
    /// Every variable dux set for the launch, as the stand-in got it.
    variables: Vec<(String, String)>,
    /// The stand-in's process id.
    pid: u32,
    /// What dux's helper got from the hook: its parent and its arguments.
    helper: Option<String>,
    /// Whether the stand-in's process is in the session of the tab's terminal.
    in_tab_session: bool,
    /// Whether the stand-in got a report secret.
    secret: bool,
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
    if start == Start::Reopen {
        session.started_providers.push("claude".to_string());
    }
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

/// Forget what the stand-in in `dir` wrote down for an earlier launch.
fn forget_records(dir: &Path) {
    for stale in ["args", "env", "pid", "hook", "helper", "done"] {
        let _ = std::fs::remove_file(dir.join(format!("record.{stale}")));
    }
}

/// An engine as [`engine_for`] makes it, on the stand-in written in `dir`.
fn engine_in(
    dir: &Path,
    start: Start,
    theirs: Theirs,
) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let agent = dir.join("agent");
    std::fs::create_dir_all(&agent).expect("agent folder");
    let stand_in = dir.join("claude");
    crate::conversation::test_scripts::write(&stand_in, STAND_IN);
    engine_for(&stand_in, &agent, start, theirs)
}

/// Wait until the stand-in in `dir` has run, and answer what it received
/// from the launch that set the variables `variables`.
fn received(dir: &Path, variables: &[(String, String)]) -> Received {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("record.done").exists() {
        assert!(Instant::now() < deadline, "the stand-in never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    let read = |suffix: &str| std::fs::read_to_string(dir.join(format!("record.{suffix}"))).ok();
    let pid: u32 = read("pid")
        .and_then(|text| text.trim().parse().ok())
        .expect("the stand-in's pid");
    let env = read("env").expect("the variables");
    let got: Vec<(String, String)> = env
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    let variables = variables
        .iter()
        .map(|(name, _)| {
            let value = got
                .iter()
                .rev()
                .find(|(got_name, _)| got_name == name)
                .map_or_else(
                    || panic!("the stand-in did not get {name}"),
                    |(_, value)| value.clone(),
                );
            (name.clone(), value)
        })
        .collect();
    Received {
        args: read("args")
            .expect("the arguments")
            .lines()
            .map(str::to_string)
            .collect(),
        variables,
        pid,
        helper: read("helper").map(|text| text.trim_end().to_string()),
        in_tab_session: false,
        secret: got
            .iter()
            .any(|(name, _)| name == crate::conversation::report::TOKEN_VARIABLE),
    }
}

/// Launch agent `s1`'s first tab on the stand-in in `dir` as a real launch
/// does, the person's `args` being `--model opus` and `theirs`, and answer the
/// start the launch ran with, what the stand-in received and the warnings said
/// for this run.
fn launch(dir: &Path, start: Start, theirs: Theirs) -> (TabStart, Received, Vec<(String, String)>) {
    forget_records(dir);
    let (engine, _tmp) = engine_in(dir, start, theirs);
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("claude")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let mut warned = Vec::new();
    let (client, plan) = loop {
        match rx
            .recv_timeout(Duration::from_secs(10))
            .expect("a launch answer")
        {
            WorkerEvent::AgentLaunchReady(ready) => break (ready.client, ready.request.plan),
            WorkerEvent::AgentLaunchFailed(failed) => {
                panic!("the launch failed: {}", failed.message)
            }
            WorkerEvent::WarnThisRun { name, sentence } => warned.push((name, sentence.plain())),
            _ => {}
        }
    };
    let mut received = received(dir, &plan.env);
    received.in_tab_session = client.process_session().is_some_and(|session| {
        crate::conversation::process_session_of(received.pid) == Some(session.sid)
    });
    client.terminate();
    assert_eq!(received.variables, plan.env, "every variable dux set");
    (plan.start, received, warned)
}

/// The variables dux sets for a Claude launch, by name, whose secret is the
/// one the stand-in got, with this dux at `dux` and its socket at `socket`.
fn expected_variables(
    received: &Received,
    dux: &Path,
    socket: Option<&Path>,
) -> Vec<(String, String)> {
    let secret = received
        .variables
        .iter()
        .find(|(name, _)| name == crate::conversation::report::TOKEN_VARIABLE)
        .map(|(_, secret)| secret.clone())
        .expect("the hooks' secret");
    let mut variables = vec![
        ("DISABLE_AUTOUPDATER".to_string(), "1".to_string()),
        (
            crate::conversation::report::TOKEN_VARIABLE.to_string(),
            secret,
        ),
    ];
    if let Some(socket) = socket {
        variables.push((
            crate::conversation::report::SOCKET_VARIABLE.to_string(),
            socket.to_string_lossy().into_owned(),
        ));
    }
    variables.push((
        crate::conversation::report::BIN_VARIABLE.to_string(),
        dux.to_string_lossy().into_owned(),
    ));
    variables
}

/// The arguments the stand-in should have got for `start` and `theirs`, with
/// dux's plugin folder `plugin` after dux's other arguments when given.
fn expected(start: &TabStart, theirs: Theirs, plugin: Option<&Path>) -> Vec<String> {
    let mut args = vec!["--model".to_string(), "opus".to_string()];
    args.extend(theirs.args());
    match start {
        TabStart::New(Some(id)) => args.extend(["--session-id".to_string(), id.to_string()]),
        TabStart::Reopen(id) => args.extend(["--resume".to_string(), id.to_string()]),
        TabStart::ContinueOnce => {}
        other => panic!("not a tracked start: {other:?}"),
    }
    if let Some(plugin) = plugin {
        args.extend([
            "--plugin-dir".to_string(),
            plugin.to_string_lossy().into_owned(),
        ]);
    }
    if let TabStart::ContinueOnce = start {
        args.push("--continue".to_string());
    }
    args
}

/// The scratch folder and home of the process of its own; `None` outside it.
fn child_dir() -> Option<(PathBuf, PathBuf)> {
    let dir = PathBuf::from(std::env::var_os(DIR_ENV)?);
    let home = home::home_dir().expect("a home");
    crate::conversation::launcher::test_home::choose(&home);
    Some((dir, home))
}

/// The launches of `start`, each with and without the person's own
/// `--settings` and `--plugin-dir`.
fn check(start: Start, dir: &Path, home: &Path) {
    let dux = dir.join("dux");
    let socket = dir.join("dux.sock");
    crate::conversation::report::set_report_socket(Some(&socket));
    let plugin = crate::conversation::launcher::reporters_dir(home).join(super::PLUGIN_FOLDER);
    for theirs in [Theirs::None, Theirs::Own] {
        let (plan_start, received, warned) = launch(dir, start, theirs);
        assert_eq!(warned, Vec::new(), "nothing to say");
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
        assert_eq!(
            received.variables,
            expected_variables(&received, &dux, Some(&socket)),
            "{case}"
        );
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

/// Open the reporters folder in `home` to its group, so dux cannot use it.
fn make_unusable(home: &Path) -> String {
    use std::os::unix::fs::PermissionsExt as _;
    let reporters = crate::conversation::launcher::reporters_dir(home);
    std::fs::create_dir_all(&reporters).expect("the reporters folder");
    std::fs::set_permissions(&reporters, std::fs::Permissions::from_mode(0o770))
        .expect("open it to the group");
    reporters.to_string_lossy().into_owned()
}

/// What dux says once when the reporters folder `shown` is open to its group.
fn unusable_notice(shown: &str) -> String {
    format!(
        "Claude starts without dux's plugin folder, because others than its owner can write to \
         {shown}. Until dux restarts, Claude tabs start without it and dux does not keep their \
         conversations: a tab that resumes continues the latest conversation in its folder with \
         the provider's resume_args. Remove {shown} and restart dux to use the folder again."
    )
}

/// The launches of the process of its own whose plugin folder cannot be used: the
/// first, planned before dux knew, already runs Claude as a provider dux does not
/// track, a new conversation as it was to start, and dux says why once.
fn check_unusable(dir: &Path, home: &Path) {
    let shown = make_unusable(home);
    let ((first, second), logged) = crate::logger::capture_for_test(|| {
        (
            launch(dir, Start::New, Theirs::Own),
            launch(dir, Start::New, Theirs::Own),
        )
    });
    let mut args = vec!["--model".to_string(), "opus".to_string()];
    args.extend(Theirs::Own.args());
    let (start, received, warned) = first;
    assert_eq!(
        start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a new conversation dux does not track"
    );
    assert_eq!(received.args, args);
    assert_eq!(received.helper, None, "no hook runs");
    assert!(!received.secret, "no secret");
    let notice = unusable_notice(&shown);
    assert_eq!(
        warned,
        [("without_duxs_options:claude".to_string(), notice.clone())]
    );

    let (start, received, warned) = second;
    assert_eq!(
        start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a provider dux does not track, in an agent that never ran it"
    );
    assert_eq!(received.args, args);
    assert!(!received.secret, "no secret");
    assert_eq!(warned, Vec::new(), "said once");
    let said: Vec<_> = logged
        .iter()
        .filter(|line| line.contains(&notice))
        .collect();
    assert_eq!(said.len(), 1, "{logged:?}");
}

/// The reopen, in the process of its own whose plugin folder cannot be used,
/// that the engine planned to follow: it continues the folder's latest
/// conversation, dux follows nothing, and the tab's record stays as it was.
fn check_unusable_reopen(dir: &Path, home: &Path) {
    let shown = make_unusable(home);
    forget_records(dir);
    let (mut engine, _tmp) = engine_in(dir, Start::Reopen, Theirs::None);
    let record = engine
        .session_store
        .tab_conversation("s1-slot", "claude")
        .expect("read");
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("claude")),
        session,
        ConversationStart::Resume,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    assert!(
        matches!(request.plan.start, TabStart::Reopen(_)),
        "{:?}",
        request.plan.start
    );
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
        })
        .expect("dispatched");
    assert!(
        engine.follows_tab_for_tests("s1-slot"),
        "planned as followed"
    );
    let (ready, warned) = next_launch_warned(&engine);
    let ready = ready.expect("the run starts");
    assert_eq!(
        ready.request.plan.start,
        TabStart::AsToday(ConversationStart::Resume),
        "the folder's latest conversation"
    );
    let received = received(dir, &ready.request.plan.env);
    let _ = engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
    assert_eq!(received.args, ["--model", "opus", "--continue"]);
    assert_eq!(received.helper, None, "no hook runs");
    assert!(!received.secret, "no secret");
    assert!(
        !engine.follows_tab_for_tests("s1-slot"),
        "dux follows nothing"
    );
    assert_eq!(
        engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read"),
        record,
        "the record stays as it was"
    );
    assert_eq!(warned, [unusable_notice(&shown)]);
    if let Some(client) = engine.providers.get_mut(TabId::new("s1-slot").as_ref_id()) {
        client.terminate();
    }
    engine.providers.clear();
}

/// Run the launch `engine` dispatches for `start_it`, in the process of its own
/// whose plugin folder cannot be used, until it came up untracked; answers the
/// tab's record after the dispatch and after the run came up.
fn run_unusable_dispatch(
    dir: &Path,
    engine: &mut crate::engine::Engine,
    start_it: impl FnOnce(&mut crate::engine::Engine),
) -> (Option<TabConversation>, Option<TabConversation>) {
    let read = |engine: &crate::engine::Engine| {
        engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read")
    };
    start_it(engine);
    let dispatched = read(engine);
    let ready = next_launch(engine).expect("the run starts");
    assert_eq!(
        ready.request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a new conversation dux does not track"
    );
    let _ = received(dir, &ready.request.plan.env);
    let _ = engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
    assert!(
        !engine.follows_tab_for_tests("s1-slot"),
        "dux follows nothing"
    );
    let after = read(engine);
    if let Some(client) = engine.providers.get_mut(TabId::new("s1-slot").as_ref_id()) {
        client.terminate();
    }
    engine.providers.clear();
    (dispatched, after)
}

/// The new conversation the engine dispatched for a tab with no record, in the
/// process of its own whose plugin folder cannot be used: the record its
/// dispatch wrote is taken back, since Claude never got its id.
fn check_unusable_new(dir: &Path, home: &Path) {
    make_unusable(home);
    forget_records(dir);
    let (mut engine, _tmp) = engine_in(dir, Start::New, Theirs::None);
    let (dispatched, after) = run_unusable_dispatch(dir, &mut engine, |engine| {
        let session = engine.session_by_id("s1").cloned().expect("the agent");
        let request = engine.build_tab_launch_request(
            TabId::new("s1-slot"),
            Some(ProviderKind::new("claude")),
            session,
            ConversationStart::Resume,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );
        assert!(
            matches!(request.plan.start, TabStart::New(Some(_))),
            "{:?}",
            request.plan.start
        );
        engine
            .apply(crate::engine::Command::DispatchAgentLaunch {
                request: Box::new(request),
            })
            .expect("dispatched");
    });
    assert!(
        dispatched.is_some(),
        "the dispatch writes the record a crash before the run leaves"
    );
    assert_eq!(after, None, "no record, as before the launch");
}

/// Start a new conversation over a tab's record, in the process of its own
/// whose plugin folder cannot be used: the record stays replaced, and names no
/// conversation, since Claude never got the id dux chose.
fn check_unusable_start_new(dir: &Path, home: &Path) {
    make_unusable(home);
    forget_records(dir);
    let (mut engine, _tmp) = engine_in(dir, Start::Reopen, Theirs::None);
    let (_, after) = run_unusable_dispatch(dir, &mut engine, |engine| {
        engine
            .start_new_conversation("s1", "s1-slot", (24, 80))
            .expect("started");
    });
    assert_eq!(after, None, "the replaced record does not come back");
}

/// The create of a new agent, in the process of its own whose plugin folder
/// cannot be used: its first tab starts a new conversation dux does not track,
/// and no record is kept for it.
fn check_create_unusable(dir: &Path, home: &Path) {
    let shown = make_unusable(home);
    forget_records(dir);
    let (mut engine, _tmp) = engine_in(dir, Start::New, Theirs::None);
    let session = engine.sessions.pop().expect("the agent");
    engine
        .session_store
        .delete_session(&session.id)
        .expect("not written yet");
    let request = create_request(&engine, session);
    assert!(
        matches!(request.plan.start, TabStart::New(Some(_))),
        "{:?}",
        request.plan.start
    );
    crate::agent_job::run_agent_launch_job(
        request,
        &engine.worker_tx.clone(),
        &engine.spawn_gate(),
    );
    let (ready, warned) = next_launch_warned(&engine);
    let ready = ready.expect("the create's run starts");
    assert_eq!(
        ready.request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a new conversation dux does not track"
    );
    let received = received(dir, &ready.request.plan.env);
    let _ = engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
    assert_eq!(received.args, ["--model", "opus"]);
    assert!(!received.secret, "no secret");
    assert!(
        !engine.follows_tab_for_tests("s1-slot"),
        "dux follows nothing"
    );
    assert_eq!(
        engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read"),
        None,
        "no record"
    );
    assert_eq!(warned, [unusable_notice(&shown)]);
    if let Some(client) = engine.providers.get_mut(TabId::new("s1-slot").as_ref_id()) {
        client.terminate();
    }
    engine.providers.clear();
}

/// The launch of a new agent's create of `session`, which starts fresh.
fn create_request(
    engine: &crate::engine::Engine,
    session: crate::model::AgentSession,
) -> crate::worker::AgentLaunchRequest {
    engine.build_agent_launch_request(
        session,
        ConversationStart::Fresh,
        (33, 101),
        crate::worker::AgentLaunchKind::Create {
            status_message: "Created agent s1.".into(),
            status_warns: false,
            status_notes: None,
            pull_request_pin: None,
            repo_path: String::new(),
            owns_worktree: false,
            startup_result: None,
            status_op_id: "op-create".to_string(),
            birth_identity: None,
        },
    )
}

/// Run agent `s1`'s first tab, started as `start` with the person's `theirs`,
/// through the engine at `pty_size` under managed settings that refuse
/// `--plugin-dir`, until its first run ended and was pruned; answers the
/// engine, the plan of that run, what the prune told the surfaces and what it
/// logged.
fn run_refused(
    dir: &Path,
    start: Start,
    theirs: Theirs,
    pty_size: (u16, u16),
) -> (
    crate::engine::Engine,
    crate::test_scratch::ScratchDir,
    TabStart,
    Option<crate::engine::PrunedPty>,
    Vec<String>,
) {
    run_refused_after(dir, start, theirs, pty_size, |_| {})
}

/// [`run_refused`], with `prepare` done to the engine before the tab starts.
fn run_refused_after(
    dir: &Path,
    start: Start,
    theirs: Theirs,
    pty_size: (u16, u16),
    prepare: impl FnOnce(&mut crate::engine::Engine),
) -> (
    crate::engine::Engine,
    crate::test_scratch::ScratchDir,
    TabStart,
    Option<crate::engine::PrunedPty>,
    Vec<String>,
) {
    forget_records(dir);
    std::fs::write(dir.join("managed"), "").expect("the managed settings");
    let (mut engine, tmp) = engine_in(dir, start, theirs);
    prepare(&mut engine);
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let request = engine.build_tab_launch_request(
        TabId::new("s1-slot"),
        Some(ProviderKind::new("claude")),
        session,
        ConversationStart::Resume,
        pty_size,
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    let plan_start = request.plan.start.clone();
    engine
        .apply(crate::engine::Command::DispatchAgentLaunch {
            request: Box::new(request),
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
    (engine, tmp, plan_start, pruned, logged)
}

/// The next launch of `engine` that came up, or `None` when none comes within
/// a few seconds.
fn next_launch(engine: &crate::engine::Engine) -> Option<Box<crate::worker::AgentLaunchReadyData>> {
    next_launch_warned(engine).0
}

/// [`next_launch`], with the plain text of each warning for this run its
/// worker sent before it.
fn next_launch_warned(
    engine: &crate::engine::Engine,
) -> (
    Option<Box<crate::worker::AgentLaunchReadyData>>,
    Vec<String>,
) {
    let mut warned = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match engine.worker_rx.recv_timeout(Duration::from_millis(100)) {
            Ok(WorkerEvent::AgentLaunchReady(ready)) => return (Some(ready), warned),
            Ok(WorkerEvent::AgentLaunchFailed(failed)) => {
                panic!("the launch failed: {}", failed.message)
            }
            Ok(WorkerEvent::WarnThisRun { sentence, .. }) => warned.push(sentence.plain()),
            Ok(_) | Err(_) => {}
        }
    }
    (None, warned)
}

/// Lines of `logged` that say Claude starts without dux's plugin folder.
fn said_without_hooks(logged: &[String]) -> usize {
    logged
        .iter()
        .filter(|line| line.contains("start without it"))
        .count()
}

/// What dux says once when Claude refuses its plugin folder.
const REFUSED_NOTICE: &str = "Claude refused dux's plugin folder, because your organization's \
    managed settings turn on disableSideloadFlags, which refuses --plugin-dir. Until dux \
    restarts, Claude tabs start without it and dux does not keep their conversations: a tab that \
    resumes continues the latest conversation in its folder with the provider's resume_args.";

/// The plain text of each one-time warning `engine` holds for no surface yet.
fn unsaid(engine: &crate::engine::Engine) -> Vec<String> {
    engine
        .unsaid_notices()
        .iter()
        .map(|status| status.message.clone())
        .collect()
}

/// The launches of the process of its own whose managed settings refuse
/// `--plugin-dir`: dux says so once, and the tab starts again as a provider dux
/// does not track, a new conversation as the refused run would have started.
fn check_sideload_refused(dir: &Path) {
    let (mut engine, _tmp, first, pruned, logged) =
        run_refused(dir, Start::New, Theirs::None, (33, 101));
    assert!(matches!(first, TabStart::New(Some(_))), "{first:?}");
    assert_eq!(
        pruned, None,
        "the surfaces hear nothing of the run that ended"
    );
    assert_eq!(said_without_hooks(&logged), 1, "{logged:?}");
    assert_eq!(unsaid(&engine), [REFUSED_NOTICE]);
    forget_records(dir);
    let again = next_launch(&engine).expect("the tab starts again");
    assert_eq!(again.request.pty_size, (33, 101), "at the tab's own size");
    assert_eq!(
        again.request.status_quiet,
        crate::statusline::QuietSurfaces::BOTH,
        "the start again says nothing of its own"
    );
    assert_eq!(
        again.request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a new conversation dux does not track"
    );
    let variables = again.request.plan.env.clone();
    let received = received(dir, &variables);
    assert_eq!(received.args, ["--model", "opus"]);
    assert_eq!(received.variables, Vec::new());
    again.client.terminate();
    assert!(engine.tab_run_verdict("s1-slot").is_none(), "no card");
    engine.providers.clear();
    assert!(!engine.provider_is_tracked(&ProviderKind::new("claude")));
    assert_eq!(
        engine
            .session_store
            .tab_conversation("s1-slot", "claude")
            .expect("read"),
        None,
        "no record, as before the refused run: Claude never got its id"
    );

    // Later launches of this dux continue the folder's latest conversation, and
    // say nothing more.
    let ((start, later, warned), logged) =
        crate::logger::capture_for_test(|| launch(dir, Start::Reopen, Theirs::None));
    assert_eq!(start, TabStart::AsToday(ConversationStart::Resume));
    assert_eq!(later.args, ["--model", "opus", "--continue"]);
    assert_eq!(warned, Vec::new());
    assert_eq!(said_without_hooks(&logged), 0, "{logged:?}");
}

/// The reopen of the process of its own whose managed settings refuse
/// `--plugin-dir`, while another tab of the agent runs Claude: the tab starts
/// again new, and says so out loud as a provider dux does not track does.
fn check_sideload_refused_reopen_beside(dir: &Path) {
    let (mut engine, _tmp, first, _, _) =
        run_refused_after(dir, Start::Reopen, Theirs::None, (24, 80), |engine| {
            engine.agent_tabs.insert(
                TabId::new("t2"),
                crate::engine::test_support::sample_tab("t2", "s1", "claude", 1),
            );
            engine.mark_in_flight(crate::engine::InFlightKey::AgentLaunch(TabId::new("t2")));
        });
    assert!(matches!(first, TabStart::Reopen(_)), "{first:?}");
    forget_records(dir);
    let again = next_launch(&engine).expect("the tab starts again");
    assert_eq!(
        again.request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh),
        "another tab of the agent runs Claude"
    );
    let session = engine.session_by_id("s1").cloned().expect("the agent");
    let crate::worker::AgentLaunchKind::Reconnect { status_message } = &again.request.kind else {
        panic!("{:?}", again.request.kind);
    };
    assert_eq!(
        status_message.message(),
        engine
            .agent_reconnect_status_message_for(
                &session,
                &ProviderKind::new("claude"),
                ConversationStart::Fresh,
            )
            .message()
    );
    assert_eq!(
        again.request.status_quiet,
        crate::statusline::QuietSurfaces::LOUD
    );
    let _ = received(dir, &again.request.plan.env);
    again.client.terminate();
    engine.providers.clear();
    engine.clear_in_flight(&crate::engine::InFlightKey::AgentLaunch(TabId::new("t2")));
}

/// The create of a new agent, in the process of its own, whose managed
/// settings refuse `--plugin-dir`: its first tab starts again without it.
fn check_create_sideload_refused(dir: &Path) {
    forget_records(dir);
    std::fs::write(dir.join("managed"), "").expect("the managed settings");
    let (mut engine, _tmp) = engine_in(dir, Start::New, Theirs::None);
    // The create writes the agent's row once its launch came up.
    let session = engine.sessions.pop().expect("the agent");
    engine
        .session_store
        .delete_session(&session.id)
        .expect("not written yet");
    let request = create_request(&engine, session);
    let first = request.plan.start.clone();
    assert!(matches!(first, TabStart::New(Some(_))), "{first:?}");
    crate::agent_job::run_agent_launch_job(
        request,
        &engine.worker_tx.clone(),
        &engine.spawn_gate(),
    );
    let ready = next_launch(&engine).expect("the create's run starts");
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
    let pruned = engine
        .prune_exited_ptys()
        .into_iter()
        .find(|pruned| pruned.id == "s1-slot");
    assert_eq!(
        pruned, None,
        "the surfaces hear nothing of the run that ended"
    );
    forget_records(dir);
    let again = next_launch(&engine).expect("the tab starts again");
    assert_eq!(again.request.pty_size, (33, 101), "at the tab's own size");
    assert_eq!(
        again.request.plan.start,
        TabStart::AsToday(ConversationStart::Fresh),
        "a new conversation dux does not track"
    );
    let variables = again.request.plan.env.clone();
    let received = received(dir, &variables);
    assert_eq!(received.args, ["--model", "opus"]);
    again.client.terminate();
    engine.providers.clear();
    assert_eq!(unsaid(&engine), [REFUSED_NOTICE]);
}

/// The launch of the process of its own whose managed settings refuse the
/// person's own `--plugin-dir`.
fn check_their_sideload_refused(dir: &Path) {
    let (engine, _tmp, _, pruned, logged) = run_refused(dir, Start::New, Theirs::Own, (24, 80));
    assert!(pruned.is_some(), "the surfaces are told the run ended");
    assert_eq!(said_without_hooks(&logged), 0, "{logged:?}");
    assert_eq!(unsaid(&engine), Vec::<String>::new());
    assert!(next_launch(&engine).is_none(), "nothing starts again");
    let verdict = engine.tab_run_verdict("s1-slot").expect("a card");
    assert_eq!(
        verdict.ending,
        crate::tab_verdict::TabRunEnding::ExitedWithStatus { status: 1 }
    );
    assert!(
        verdict.excerpt.iter().any(|line| line
            .contains("--plugin-dir is disabled by your organization's managed settings")),
        "Claude's words: {:?}",
        verdict.excerpt
    );
    assert!(
        super::PLUGIN.may_leave_out(&[]),
        "dux still passes its folder"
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
        Ok("unusable-reopen") => check_unusable_reopen(&dir, &home),
        Ok("unusable-new") => check_unusable_new(&dir, &home),
        Ok("unusable-start-new") => check_unusable_start_new(&dir, &home),
        Ok("sideload-reopen-beside") => check_sideload_refused_reopen_beside(&dir),
        Ok("create-unusable") => check_create_unusable(&dir, &home),
        Ok("sideload") => check_sideload_refused(&dir),
        Ok("their-sideload") => check_their_sideload_refused(&dir),
        Ok("create-sideload") => check_create_sideload_refused(&dir),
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
            "known_cli::claude::launch_tests::launch_claude_in_a_home_of_its_own",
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
fn a_launch_whose_folder_cannot_be_used_starts_a_new_conversation_dux_does_not_track_and_says_why_once()
 {
    in_a_home_of_its_own("unusable");
}

#[test]
fn a_reopen_whose_folder_cannot_be_used_continues_the_folders_latest_and_keeps_the_record() {
    in_a_home_of_its_own("unusable-reopen");
}

#[test]
fn a_new_conversation_whose_folder_cannot_be_used_leaves_the_tab_without_a_record() {
    in_a_home_of_its_own("unusable-new");
}

#[test]
fn a_new_conversation_started_on_purpose_whose_folder_cannot_be_used_leaves_no_record() {
    in_a_home_of_its_own("unusable-start-new");
}

#[test]
fn a_refused_reopen_beside_another_tab_of_claude_says_it_started_fresh() {
    in_a_home_of_its_own("sideload-reopen-beside");
}

#[test]
fn a_create_whose_folder_cannot_be_used_starts_a_new_conversation_dux_does_not_track() {
    in_a_home_of_its_own("create-unusable");
}

#[test]
fn a_tab_whose_plugin_folder_managed_settings_refuse_starts_again_without_it_and_later_ones_leave_it_out()
 {
    in_a_home_of_its_own("sideload");
}

#[test]
fn a_create_whose_plugin_folder_managed_settings_refuse_starts_again_without_it() {
    in_a_home_of_its_own("create-sideload");
}

#[test]
fn a_refusal_of_the_persons_own_plugin_folder_ends_with_claudes_words_and_starts_nothing_again() {
    in_a_home_of_its_own("their-sideload");
}
