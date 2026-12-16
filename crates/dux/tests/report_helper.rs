//! Runs the built `dux report-conversation` the way a CLI's hook runs it: it
//! must exit 0 within its limit, whatever its input and whether or not a dux
//! answers, print only its CLI's text, and touch no config folder. One journey
//! goes the whole way, from the helper to the record of a running dux.

use std::io::Write as _;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The most the helper may take, with room for a loaded machine.
const LIMIT: Duration = Duration::from_millis(3500);

/// Under it the helper did not wait for its two-second limit.
const AT_ONCE: Duration = Duration::from_millis(1500);

/// What makes a `test-support` build's helper answer for one CLI.
const TEST_ANSWER: &str = "DUX_TEST_HELPER_ANSWERS_FOR";

struct Ran {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    took: Duration,
}

/// Whether the helper's input ends after what the test writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Ends,
    NeverEnds,
}

/// Run the helper for `cli` in an empty home, with `socket` as its socket, and
/// feed it `input`.
fn run_helper(
    home: &std::path::Path,
    cli: &str,
    input: &[u8],
    socket: Option<&std::path::Path>,
    ends: Input,
) -> Ran {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dux"));
    command
        .args(["report-conversation", cli])
        .env("HOME", home)
        .env("DUX_HOME", home.join("dux"))
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("DUX_REPORT_TOKEN", "t".repeat(32))
        .env_remove(TEST_ANSWER);
    match socket {
        Some(socket) => command.env("DUX_REPORT_SOCKET", socket),
        None => command.env_remove("DUX_REPORT_SOCKET"),
    };
    run(command, input, ends)
}

/// Run the helper `command` is set up for, feeding it `input`.
fn run(mut command: Command, input: &[u8], ends: Input) -> Ran {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = command.spawn().expect("spawn the helper");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input).expect("write the input");
    let held = if ends == Input::NeverEnds {
        Some(stdin)
    } else {
        drop(stdin);
        None
    };
    let out = child.wait_with_output().expect("wait");
    let took = started.elapsed();
    drop(held);
    Ran {
        code: out.status.code(),
        stdout: out.stdout,
        stderr: out.stderr,
        took,
    }
}

fn assert_quiet(ran: &Ran, label: &str) {
    assert_eq!(ran.code, Some(0), "{label}");
    assert!(
        ran.stdout.is_empty(),
        "{label} printed {:?}",
        String::from_utf8_lossy(&ran.stdout)
    );
    assert!(
        ran.stderr.is_empty(),
        "{label} wrote {:?}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert!(ran.took < LIMIT, "{label} took {:?}", ran.took);
}

#[test]
fn the_helper_exits_zero_and_prints_nothing_for_broken_input_or_no_dux() {
    let home = tempfile::tempdir().expect("home");
    let good = br#"{"session_id":"abc","hook_event_name":"SessionStart"}"#;
    let closed = home.path().join("closed.sock");
    let listener = UnixListener::bind(&closed).expect("bind");
    // Accepts and closes every connection until the test ends.
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    for cli in [
        "claude",
        "codex",
        "opencode",
        "copilot",
        "grok",
        "agy",
        "nothing-known",
    ] {
        assert_quiet(
            &run_helper(home.path(), cli, b"{\"session_id\":", None, Input::Ends),
            &format!("{cli} with broken JSON"),
        );
        // Claude's answer travels in its terminal, not the socket.
        if cli == "claude" {
            continue;
        }
        assert_quiet(
            &run_helper(
                home.path(),
                cli,
                good,
                Some(&home.path().join("none.sock")),
                Input::Ends,
            ),
            &format!("{cli} with no socket"),
        );
    }
    for cli in ["codex", "agy", "grok", "opencode"] {
        assert_quiet(
            &run_helper(home.path(), cli, good, Some(&closed), Input::Ends),
            &format!("{cli} with a closed socket"),
        );
    }
    for folder in ["dux", "xdg", ".config", ".dux"] {
        assert!(
            !home.path().join(folder).exists(),
            "the helper made {folder}: it touches no config folder"
        );
    }
}

#[test]
fn claudes_helper_answers_with_a_line_naming_the_process_that_ran_it_and_needs_no_socket() {
    let home = tempfile::tempdir().expect("home");
    let input = br#"{"session_id":"abc","hook_event_name":"UserPromptSubmit"}"#;
    let ran = run_helper(home.path(), "claude", input, None, Input::Ends);
    assert_eq!(ran.code, Some(0));
    let answer: serde_json::Value = serde_json::from_slice(&ran.stdout).expect("JSON");
    let sequence = answer["terminalSequence"]
        .as_str()
        .expect("a terminal sequence");
    assert!(
        sequence.starts_with(&format!("\u{1b}]1;DUX1 claude {} ", std::process::id())),
        "names its parent, the CLI that runs the hook: {sequence:?}"
    );
    assert!(sequence.contains(" abc 1 "), "{sequence:?}");
}

#[test]
fn the_helper_gives_up_on_input_that_never_ends_within_its_limit() {
    let home = tempfile::tempdir().expect("home");
    let ran = run_helper(
        home.path(),
        "codex",
        b"{\"session_id\":\"ab",
        None,
        Input::NeverEnds,
    );
    assert_quiet(&ran, "input that never ends");
    assert!(
        ran.took >= Duration::from_millis(1500),
        "it waited for its input up to its limit, {:?}",
        ran.took
    );
}

#[test]
fn the_helper_prints_its_text_whether_or_not_the_report_is_taken() {
    let home = tempfile::tempdir().expect("home");
    let silent = home.path().join("silent.sock");
    let listener = UnixListener::bind(&silent).expect("bind");
    // Accepts every connection and never answers, until the test ends.
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
    for socket in [None, Some(home.path().join("none.sock")), Some(silent)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dux"));
        command
            .args(["report-conversation", "copilot"])
            .env("HOME", home.path())
            .env("DUX_REPORT_TOKEN", "t".repeat(32))
            .env(TEST_ANSWER, "copilot");
        match &socket {
            Some(socket) => command.env("DUX_REPORT_SOCKET", socket),
            None => command.env_remove("DUX_REPORT_SOCKET"),
        };
        let ran = run(command, br#"{"session_id":"abc"}"#, Input::Ends);
        assert_eq!(ran.code, Some(0), "{socket:?}");
        assert_eq!(
            String::from_utf8_lossy(&ran.stdout),
            "dux knows this conversation as abc\n",
            "{socket:?}"
        );
        assert!(ran.took < LIMIT, "{socket:?} took {:?}", ran.took);
    }
}

/// A copilot agent `s1` in project `p1`, whose provider dux knows as Copilot
/// without running anything, serving its control socket the way the terminal
/// UI does.
fn copilot_dux() -> (
    dux_core::engine::Engine,
    dux_web::background::BackgroundServer,
    std::path::PathBuf,
    dux_core::test_scratch::ScratchDir,
) {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = dux_core::test_scratch::ScratchDir::new();
    let root = tmp.path().to_path_buf();
    // The config folder is owner-only, and the control socket goes nowhere else.
    std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
    let paths = dux_core::config::DuxPaths {
        root: root.clone(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).expect("worktrees");
    // A copilot that is not there: nothing the engine looks up runs a real CLI.
    std::fs::write(
        &paths.config_path,
        format!(
            "[ui]\ngithub_integration = false\n\n[server]\ntailscale = \"no\"\n\n\
             [providers.copilot]\ncommand = \"{}\"\n",
            root.join("absent").join("copilot").display()
        ),
    )
    .expect("config");
    let now = chrono::Utc::now();
    let store = dux_core::storage::SessionStore::open(&paths.sessions_db_path).expect("store");
    store
        .upsert_project(&dux_core::config::ProjectConfig {
            id: "p1".to_string(),
            path: root.display().to_string(),
            name: Some("p1".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .expect("project");
    store
        .create_session(&dux_core::model::AgentSession {
            id: "s1".to_string(),
            slot_tab_id: "s1-slot".to_string(),
            provider: dux_core::model::ProviderKind::new("copilot"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: false,
            status: dux_core::model::SessionStatus::Detached,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "p1".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "feat".to_string(),
                    initial_branch: "feat".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: root.display().to_string(),
                },
            ),
        })
        .expect("agent");
    drop(store);
    let mut engine = dux_web::bootstrap::bootstrap_engine(&paths).expect("bootstrap");
    engine.know_provider_cli_for_tests(
        "copilot",
        dux_core::conversation::KnownCli::Copilot,
        "1.0.127",
    );
    assert_eq!(
        dux_core::control_socket::open(&mut engine.single_instance_lock, &paths.socket_path),
        None
    );
    let server = dux_web::background::BackgroundServer::start_control_only(&mut engine)
        .expect("the socket serve starts")
        .expect("the engine holds its socket");
    (engine, server, paths.socket_path, tmp)
}

#[test]
fn a_hooks_report_moves_the_record_of_a_running_dux_without_waiting_for_it() {
    let (mut engine, mut server, socket, _tmp) = copilot_dux();
    let secret = engine.begin_first_tab_launch_for_tests("s1");
    let variables = dux_core::conversation::report::report_variables(&secret);
    assert!(
        variables
            .iter()
            .any(|(name, value)| name == "DUX_REPORT_SOCKET"
                && *value == socket.display().to_string()),
        "{variables:?}"
    );

    // The engine is not serviced while the hook runs, as a busy dux is not.
    let home = tempfile::tempdir().expect("home");
    let mut command = Command::new(env!("CARGO_BIN_EXE_dux"));
    command
        .args(["report-conversation", "copilot"])
        .env("HOME", home.path())
        .env_remove("DUX_REPORT_TOKEN")
        .env_remove("DUX_REPORT_SOCKET")
        .envs(variables)
        .env(TEST_ANSWER, "copilot");
    let ran = run(command, br#"{"session_id":"fromthehook"}"#, Input::Ends);
    assert_eq!(ran.code, Some(0));
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout),
        "dux knows this conversation as fromthehook\n"
    );
    assert!(ran.took < AT_ONCE, "the hook waited {:?}", ran.took);

    let record = |engine: &dux_core::engine::Engine| {
        engine
            .session_store
            .tab_conversation("s1-slot", "copilot")
            .expect("read")
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    while record(&engine)
        .and_then(|row| row.conversation_id)
        .as_deref()
        != Some("fromthehook")
    {
        assert!(
            Instant::now() < deadline,
            "the report never moved the record"
        );
        server.service(&mut engine);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(record(&engine).expect("a record").used);
    let _ = server.hand_over(&mut engine);
}
