//! Runs the built `dux report-conversation` the way a CLI's hook runs it: it
//! must exit 0 with nothing printed, within its limit, whatever its input and
//! whether or not a dux answers, and touch no config folder.

use std::io::Write as _;
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The most the helper may take, with room for a loaded machine.
const LIMIT: Duration = Duration::from_millis(3500);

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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match socket {
        Some(socket) => command.env("DUX_REPORT_SOCKET", socket),
        None => command.env_remove("DUX_REPORT_SOCKET"),
    };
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
    for cli in ["codex", "agy", "grok", "claude", "opencode"] {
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
