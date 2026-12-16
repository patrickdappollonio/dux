//! Runs the built `dux report-conversation` the way a CLI's hook runs it: it
//! must exit 0 within its limit, whatever its input and whether or not a dux
//! answers, print only its CLI's text, and touch no config folder; agy's helper
//! ends with the status of the person's title command, which it becomes. One
//! journey goes the whole way, from the helper to the record of a running dux.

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

/// The person's own title command, which agy's helper becomes.
const TITLE_COMMAND: &str = "DUX_REPORT_TITLE_COMMAND";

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
        .env_remove(TEST_ANSWER)
        .env_remove(TITLE_COMMAND);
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

/// What a report socket saw of one report: whether `watched` existed before
/// it answered, and the report's body.
type Seen = (bool, String);

/// A socket that holds each report until `watched` exists or `hold` passes,
/// then answers 204, or never answers when `hold` is `None`; answers what it
/// saw once the test ends it.
fn report_socket(
    path: &std::path::Path,
    watched: std::path::PathBuf,
    hold: Option<Duration>,
) -> std::thread::JoinHandle<Vec<Seen>> {
    use std::io::Read as _;
    let listener = UnixListener::bind(path).expect("bind");
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut silent = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while !String::from_utf8_lossy(&request).contains("\"time_ms\"") {
                let read = stream.read(&mut chunk).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            if request.starts_with("GET /end") {
                break;
            }
            let body = request
                .split_once("\r\n\r\n")
                .map_or_else(String::new, |(_, body)| body.to_string());
            let Some(hold) = hold else {
                seen.push((watched.exists(), body));
                silent.push(stream);
                continue;
            };
            let until = Instant::now() + hold;
            while !watched.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            seen.push((watched.exists(), body));
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
        }
        seen
    })
}

/// Whether a socket answers a report.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Taken,
    Never,
}

/// A socket that reads each report, answers 204 when `answer` says so, and
/// reads on until the helper closes its end; answers, once the test ends it,
/// each report's body and when its sender closed.
fn closing_socket(
    path: &std::path::Path,
    answer: Answer,
) -> std::thread::JoinHandle<Vec<(String, Instant)>> {
    use std::io::Read as _;
    let listener = UnixListener::bind(path).expect("bind");
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut request = Vec::new();
            let mut chunk = [0u8; 4096];
            while !String::from_utf8_lossy(&request).contains("\"time_ms\"") {
                let read = stream.read(&mut chunk).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            if request.starts_with("GET /end") {
                break;
            }
            if answer == Answer::Taken {
                let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
            }
            while stream.read(&mut chunk).is_ok_and(|read| read > 0) {}
            let body = request
                .split_once("\r\n\r\n")
                .map_or_else(String::new, |(_, body)| body.to_string());
            seen.push((body, Instant::now()));
        }
        seen
    })
}

/// End a socket [`report_socket`] or [`closing_socket`] serves, and answer
/// what it saw.
fn end_socket<T>(path: &std::path::Path, server: std::thread::JoinHandle<T>) -> T {
    let mut end = std::os::unix::net::UnixStream::connect(path).expect("connect");
    end.write_all(b"GET /end \"time_ms\"")
        .expect("end the socket");
    server.join().expect("the socket")
}

/// The helper for agy, reporting to `socket`, whose person's title command
/// runs `script` with `home` as its first argument.
fn agy_helper(home: &std::path::Path, script: &str, socket: &std::path::Path) -> Command {
    let title = home.join("title.sh");
    std::fs::write(&title, script).expect("the title command");
    let mut command = Command::new(env!("CARGO_BIN_EXE_dux"));
    command
        .args(["report-conversation", "agy"])
        .env("HOME", home)
        .env("DUX_REPORT_TOKEN", "t".repeat(32))
        .env("DUX_REPORT_SOCKET", socket)
        .env(
            TITLE_COMMAND,
            format!("exec sh '{}' '{}'", title.display(), home.display()),
        )
        .env_remove(TEST_ANSWER);
    command
}

/// One input agy gives its title command.
fn agy_input() -> Vec<u8> {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../dux-core/tests/fixtures/agy_title_inputs.json"
    ))
    .expect("the fixture reads");
    serde_json::to_vec(&fixture["whole_input"]).expect("the input")
}

/// What agy has of one run of its title command.
struct AgySaw {
    /// The exit status; `None` when agy stopped the run.
    code: Option<i32>,
    /// Everything the run printed.
    output: String,
    /// How long after the start both the exit and the end of the output came.
    ended: Duration,
}

/// Run `command` as agy runs its title command: write it `input`, close it,
/// and wait for the program to exit and for its output to close, stopping
/// the program with a signal it cannot catch once `stop_after` passes.
fn as_agy_runs(mut command: Command, input: &[u8], stop_after: Option<Duration>) -> AgySaw {
    use std::io::Read as _;
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let started = Instant::now();
    let mut child = command.spawn().expect("spawn the helper");
    let mut stdin = child.stdin.take().expect("stdin");
    let input = input.to_vec();
    // A program that does not read its input holds no one up.
    std::thread::spawn(move || drop(stdin.write_all(&input)));
    let mut stdout = child.stdout.take().expect("stdout");
    let reader = std::thread::spawn(move || {
        let mut output = Vec::new();
        let _ = stdout.read_to_end(&mut output);
        (output, started.elapsed())
    });
    if let Some(stop_after) = stop_after {
        std::thread::sleep(stop_after);
        child.kill().expect("stop the run");
    }
    let status = child.wait().expect("wait");
    let exited = started.elapsed();
    let (output, closed) = reader.join().expect("the output");
    AgySaw {
        code: status.code(),
        output: String::from_utf8_lossy(&output).into_owned(),
        ended: exited.max(closed),
    }
}

#[test]
fn agy_runs_the_persons_title_command_through_dux_as_it_runs_it_alone() {
    let home = tempfile::tempdir().expect("home");
    let input = agy_input();
    let got = home.path().join("got");
    let socket = home.path().join("dux.sock");
    let server = report_socket(&socket, got.clone(), Some(Duration::from_millis(1500)));
    let script = "cat > \"$1/got\"\nprintf 'T-FIRST'\nexit 3\n";

    let saw = as_agy_runs(agy_helper(home.path(), script, &socket), &input, None);
    assert_eq!(saw.code, Some(3), "agy sees the command's own exit status");
    assert_eq!(saw.output, "T-FIRST");
    assert!(
        saw.ended < AT_ONCE,
        "the run ended {:?} in, while dux held its report",
        saw.ended
    );
    assert_eq!(std::fs::read(&got).expect("its input"), input);

    let seen = end_socket(&socket, server);
    assert_eq!(seen.len(), 1, "{seen:?}");
    let (title_had_its_input, body) = &seen[0];
    assert!(
        title_had_its_input,
        "the title command had its input while dux had not answered yet"
    );
    let body: serde_json::Value = serde_json::from_str(body).expect("JSON");
    assert_eq!(body["cli"], "agy");
    assert_eq!(body["event"], "used");
    assert_eq!(body["id"], "4d22f7eb-e419-43a0-8ba7-2f38970ca8e2");
    assert!(
        !seen[0].1.contains("person@example.com") && !seen[0].1.contains("/work"),
        "nothing else of agy's input leaves the helper: {}",
        seen[0].1
    );
}

#[test]
fn a_title_command_agy_stops_runs_no_further_and_the_report_still_arrives() {
    let home = tempfile::tempdir().expect("home");
    let ran_on = home.path().join("ran-on");
    let socket = home.path().join("dux.sock");
    let server = closing_socket(&socket, Answer::Taken);
    let script = "sleep 1\ntouch \"$1/ran-on\"\n";

    let saw = as_agy_runs(
        agy_helper(home.path(), script, &socket),
        &agy_input(),
        Some(Duration::from_millis(300)),
    );
    assert_eq!(saw.code, None, "agy stopped it");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!ran_on.exists(), "the stopped title command ran on");

    let seen = end_socket(&socket, server);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(
        seen[0].0.contains("4d22f7eb-e419-43a0-8ba7-2f38970ca8e2"),
        "{}",
        seen[0].0
    );
}

#[test]
fn agys_title_waits_for_nothing_of_duxs_and_duxs_report_ends_within_its_limit() {
    let home = tempfile::tempdir().expect("home");
    // Slow to start and never reading its input.
    let script = "sleep 0.3\nprintf 'T-SLOW'\n";
    for persons in [true, false] {
        let socket = home.path().join(format!("dux-{persons}.sock"));
        let server = closing_socket(&socket, Answer::Never);
        let mut command = agy_helper(home.path(), script, &socket);
        if !persons {
            command.env_remove(TITLE_COMMAND);
        }
        let started = Instant::now();
        let saw = as_agy_runs(command, &agy_input(), None);
        assert_eq!(saw.code, Some(0), "with a title command: {persons}");
        assert_eq!(saw.output, if persons { "T-SLOW" } else { "" });
        assert!(
            saw.ended < AT_ONCE,
            "with a title command ({persons}) the run ended {:?} in, waiting for dux",
            saw.ended
        );

        std::thread::sleep(LIMIT);
        let seen = end_socket(&socket, server);
        assert_eq!(seen.len(), 1, "with a title command ({persons}): {seen:?}");
        let gave_up = seen[0].1.duration_since(started);
        assert!(
            gave_up < LIMIT,
            "with a title command ({persons}) dux's report gave up {gave_up:?} in"
        );
    }
}

#[test]
fn the_persons_title_command_runs_through_the_sh_path_finds() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = tempfile::tempdir().expect("home");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    let sh = bin.join("sh");
    std::fs::write(&sh, "#!/bin/sh\ntouch \"$0.ran\"\nexec /bin/sh \"$@\"\n").expect("sh");
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let socket = home.path().join("dux.sock");
    let server = closing_socket(&socket, Answer::Taken);
    let mut command = agy_helper(home.path(), "", &socket);
    let path = std::env::var("PATH").unwrap_or_default();
    command
        .env("PATH", format!("{}:{path}", bin.display()))
        .env(TITLE_COMMAND, "printf 'T-PATH'");

    let saw = as_agy_runs(command, &agy_input(), None);
    assert_eq!(saw.code, Some(0));
    assert_eq!(saw.output, "T-PATH");
    assert!(bin.join("sh.ran").exists(), "the sh on PATH ran it");
    end_socket(&socket, server);
}

#[test]
fn an_input_too_large_for_dux_still_reaches_the_persons_title_command_whole() {
    let home = tempfile::tempdir().expect("home");
    let mut input = br#"{"agent_state":"idle","conversation_id":"4d22f7eb-e419-43a0-8ba7-2f38970ca8e2","padding":""#.to_vec();
    input.extend(std::iter::repeat_n(b'a', 2 * 1024 * 1024));
    input.extend_from_slice(b"\"}");
    let got = home.path().join("got");
    let socket = home.path().join("dux.sock");
    let server = report_socket(&socket, got.clone(), Some(Duration::ZERO));
    let script = "cat > \"$1/got\"\nprintf 'T-BIG'\n";

    let saw = as_agy_runs(agy_helper(home.path(), script, &socket), &input, None);
    assert_eq!(saw.code, Some(0));
    assert_eq!(saw.output, "T-BIG");
    assert!(
        std::fs::read(&got).expect("its input") == input,
        "the title command got all {} bytes",
        input.len()
    );
    assert!(saw.ended < LIMIT, "{:?}", saw.ended);
    assert_eq!(
        end_socket(&socket, server),
        Vec::new(),
        "dux reads none of it"
    );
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
