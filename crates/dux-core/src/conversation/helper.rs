//! `dux report-conversation <cli>`: the command a CLI's hook runs to tell the
//! dux that started it which conversation its tab shows.
//!
//! It reads the hook's JSON from standard input, lets that CLI's own code
//! decide what to report and what to print, prints only what that CLI's code
//! gives it, whether or not dux takes the report, and posts the report to the
//! control socket when there is one: a session-start hook's output becomes
//! text for the model. It never breaks or
//! delays the CLI: whatever happens, its own work ends within [`TIME_LIMIT`],
//! it exits 0 unless it has become the person's own command, and it loads no
//! config, writes no log and resolves no remote.
//! Where dux's hook takes the place of one of the person's own, the helper
//! leaves its report to a process of its own, which reads the input and
//! passes the whole of it on, and becomes the person's command through the
//! `sh` on `PATH`, as the CLI would have run it: the CLI has that command's
//! output, exit status and end, and stops it as it stops its own. The report's
//! process holds none of the CLI's output and ends within [`TIME_LIMIT`] by
//! itself.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::KnownCli;
use super::report::{REPORT_ROUTE, SOCKET_VARIABLE, SocketEvent, SocketReport, TOKEN_VARIABLE};

/// The hidden subcommand that runs the helper.
pub const SUBCOMMAND: &str = "report-conversation";

/// The word after the CLI's name that runs the helper as the report's process
/// of its own, passing its input on to its output.
const PASS_INPUT_ON: &str = "--pass-input-on";

/// The most input the helper reads; a longer one is not read at all.
const INPUT_LIMIT: u64 = 1024 * 1024;

/// How long the helper may run, from start to exit.
const TIME_LIMIT: Duration = Duration::from_secs(2);

/// What the helper knows besides the hook's input.
#[derive(Clone, Debug)]
pub(crate) struct HelperEnv {
    /// The launch's secret, from [`TOKEN_VARIABLE`].
    pub token: Option<String>,
    /// Now, in milliseconds since the Unix epoch.
    pub time_ms: u64,
}

/// What one CLI's code makes of its hook's input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HelperAnswer {
    /// The report to post to the control socket.
    pub report: Option<HookReport>,
    /// The text to print for the CLI.
    pub output: Option<String>,
}

/// A report to post: what the hook says is on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HookReport {
    /// What is on screen.
    pub event: SocketEvent,
    /// The conversation.
    pub id: Option<String>,
    /// The file the CLI keeps it in, when the hook names one.
    pub transcript_path: Option<String>,
}

/// Run the helper with the words after the subcommand, and exit 0; for a CLI
/// whose report runs apart, become the person's command or exit at once.
pub fn run(args: &[OsString]) -> ! {
    // A panic must not print to the CLI's terminal or end with another code.
    std::panic::set_hook(Box::new(|_| {}));
    let deadline = Instant::now() + TIME_LIMIT;
    let cli = args
        .first()
        .and_then(|word| word.to_str())
        .and_then(KnownCli::parse);
    let passes_input_on = args.get(1).is_some_and(|word| word == PASS_INPUT_ON);
    if let Some(cli) = cli.filter(|cli| cli.report_runs_apart() && !passes_input_on) {
        report_apart_and_become(cli, cli.command_beside_report());
    }
    let env = HelperEnv {
        token: std::env::var(TOKEN_VARIABLE).ok(),
        time_ms: now_ms(),
    };
    let socket = std::env::var_os(SOCKET_VARIABLE).map(PathBuf::from);
    let (pass_on, passed_on) = if passes_input_on {
        output_for_passing_on().map(pass_on_to).unzip()
    } else {
        (None, None)
    };
    let (sender, receiver) = std::sync::mpsc::channel::<Option<String>>();
    // The work runs beside the clock, so a stdin that never closes or a socket
    // that never answers is left behind at the deadline. The text goes back
    // before the report is posted, so it is printed whether or not dux takes
    // the report; the thread ends, and drops `sender`, once the post is done.
    let _ = std::thread::Builder::new().spawn(move || {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(cli) = cli else { return };
            let bytes = read_bytes(std::io::stdin().lock(), pass_on.as_ref());
            // The person's command sees the end of its input once it is read.
            drop(pass_on);
            let Some(bytes) = bytes else { return };
            let (output, report) = serde_json::from_slice(&bytes)
                .map_or((None, None), |input| answer(cli, &input, &env));
            let _ = sender.send(output);
            if let (Some(report), Some(socket)) = (report, socket) {
                let _ = post_report(&socket, &report, deadline);
            }
        }));
    });
    let remaining = || deadline.saturating_duration_since(Instant::now());
    if let Ok(Some(output)) = receiver.recv_timeout(remaining()) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(output.as_bytes());
        let _ = stdout.flush();
    }
    // Each answers at once when its thread has ended, else at the deadline.
    let _ = receiver.recv_timeout(remaining());
    if let Some(passed_on) = passed_on {
        let _ = passed_on.recv_timeout(remaining());
    }
    std::process::exit(0)
}

/// Leave the report to a process of its own, which reads the CLI's input and
/// passes it on, and become the person's `command` with that input, so the CLI
/// has the command's own output, exit status and end; without a command, exit
/// 0 at once. The report's process holds none of the CLI's output, so the CLI
/// waits for neither it nor dux.
fn report_apart_and_become(cli: KnownCli, command: Option<String>) -> ! {
    let report = std::env::current_exe().ok().and_then(|dux| {
        std::process::Command::new(dux)
            .args([SUBCOMMAND, cli.as_str(), PASS_INPUT_ON])
            .stdout(if command.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
    });
    let Some(command) = command else {
        std::process::exit(0)
    };
    let mut title = std::process::Command::new("sh");
    title.args(["-c", &command]);
    // Without a report's process, the command reads the CLI's input itself.
    if let Some(input) = report.and_then(|mut report| report.stdout.take()) {
        title.stdin(input);
    }
    let _ = std::os::unix::process::CommandExt::exec(&mut title);
    // The exit status of a shell that cannot run the command.
    std::process::exit(127)
}

/// The output the input is passed on to, taken from standard output, which
/// then goes to `/dev/null`, so the person's command sees the end of its input
/// once it is passed on, while the report may still be on its way.
fn output_for_passing_on() -> Option<std::fs::File> {
    use std::os::fd::AsFd as _;
    let output = std::io::stdout().as_fd().try_clone_to_owned().ok()?;
    let null = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/null")
        .ok()?;
    rustix::stdio::dup2_stdout(&null).ok()?;
    Some(std::fs::File::from(output))
}

/// A sender whose pieces of input a thread of their own writes to `output`,
/// so a command that reads slowly or not at all holds no reader up, and a
/// receiver that answers once the thread has ended; the input ends once the
/// sender is dropped.
fn pass_on_to(
    mut output: std::fs::File,
) -> (
    std::sync::mpsc::Sender<Vec<u8>>,
    std::sync::mpsc::Receiver<()>,
) {
    let (sender, pieces) = std::sync::mpsc::channel::<Vec<u8>>();
    let (ended, passed_on) = std::sync::mpsc::channel::<()>();
    let _ = std::thread::Builder::new().spawn(move || {
        let _ended = ended;
        for piece in pieces {
            if output.write_all(&piece).is_err() {
                return;
            }
        }
    });
    (sender, passed_on)
}

/// What `cli`'s code makes of the hook's `input`: the text to print, and the
/// report to post when the launch gave the helper a secret.
fn answer(
    cli: KnownCli,
    input: &serde_json::Value,
    env: &HelperEnv,
) -> (Option<String>, Option<SocketReport>) {
    let answer = cli.helper_answer(input, env);
    let report = answer
        .report
        .zip(env.token.as_ref())
        .map(|(report, token)| SocketReport {
            token: token.clone(),
            cli: cli.as_str().to_string(),
            event: report.event,
            id: report.id,
            time_ms: env.time_ms,
            transcript_path: report.transcript_path,
        });
    (answer.output, report)
}

/// The variable that makes the helper answer for one CLI the way a test needs,
/// naming that CLI. Only a build with `test-support` reads it, so no CLI's hook
/// reports through it in a normal build.
#[cfg(any(test, feature = "test-support"))]
pub const TEST_ANSWER_VARIABLE: &str = "DUX_TEST_HELPER_ANSWERS_FOR";

/// The answer of the CLI [`TEST_ANSWER_VARIABLE`] names: the input's
/// `session_id` reported as used, and a line of text that names it.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn test_answer(cli: KnownCli, input: &serde_json::Value) -> Option<HelperAnswer> {
    let asked = std::env::var(TEST_ANSWER_VARIABLE).ok()?;
    if KnownCli::parse(&asked) != Some(cli) {
        return None;
    }
    let id = input.get("session_id")?.as_str()?.to_string();
    Some(HelperAnswer {
        output: Some(format!("dux knows this conversation as {id}\n")),
        report: Some(HookReport {
            event: SocketEvent::Used,
            id: Some(id),
            transcript_path: None,
        }),
    })
}

/// The hook's input, `None` when it is longer than [`INPUT_LIMIT`]. With
/// `pass_on`, every piece of it is sent there as it is read, to its end however
/// long it is.
fn read_bytes(
    mut input: impl Read,
    pass_on: Option<&std::sync::mpsc::Sender<Vec<u8>>>,
) -> Option<Vec<u8>> {
    let limit = usize::try_from(INPUT_LIMIT).ok()?;
    let mut bytes = Vec::new();
    let mut too_long = false;
    let mut piece = [0u8; 16 * 1024];
    loop {
        let read = match input.read(&mut piece) {
            Ok(0) => break,
            Ok(read) => read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if let Some(pass_on) = pass_on {
            let _ = pass_on.send(piece[..read].to_vec());
        }
        if !too_long {
            bytes.extend_from_slice(&piece[..read]);
            too_long = bytes.len() > limit;
            if too_long {
                pass_on?;
                bytes = Vec::new();
            }
        }
    }
    (!too_long).then_some(bytes)
}

/// Post `body` to the control socket at `socket` and answer the response's
/// status, giving up at `deadline`.
fn post_report(socket: &Path, body: &SocketReport, deadline: Instant) -> std::io::Result<u16> {
    let timed_out = || std::io::Error::from(std::io::ErrorKind::TimedOut);
    let remaining =
        || Some(deadline.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero());
    let json = serde_json::to_vec(body)?;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(remaining().ok_or_else(timed_out)?))?;
    let head = format!(
        "POST {REPORT_ROUTE} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        json.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&json)?;
    stream.set_read_timeout(Some(remaining().ok_or_else(timed_out)?))?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 256];
    while !response.windows(2).any(|pair| pair == b"\r\n") {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        response.extend_from_slice(&chunk[..read]);
    }
    std::str::from_utf8(&response)
        .ok()
        .and_then(|text| text.split(' ').nth(1))
        .and_then(|status| status.parse().ok())
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn body() -> SocketReport {
        SocketReport {
            token: "t".repeat(32),
            cli: "codex".to_string(),
            event: SocketEvent::Used,
            id: Some("abc".to_string()),
            time_ms: 1,
            transcript_path: None,
        }
    }

    #[test]
    fn input_over_the_limit_is_not_read() {
        assert_eq!(
            read_bytes(&br#"{"session_id":"abc"}"#[..], None),
            Some(br#"{"session_id":"abc"}"#.to_vec())
        );
        let mut long = b"\"".to_vec();
        long.extend(std::iter::repeat_n(b'a', 1024 * 1024));
        long.push(b'"');
        assert_eq!(read_bytes(&long[..], None), None);
    }

    #[test]
    fn a_missing_or_closed_socket_fails_at_once_and_a_silent_one_at_the_deadline() {
        let folder = tempfile::tempdir().expect("folder");
        let deadline = Instant::now() + Duration::from_secs(2);
        assert!(post_report(&folder.path().join("none.sock"), &body(), deadline).is_err());

        let closed = folder.path().join("closed.sock");
        let listener = UnixListener::bind(&closed).expect("bind");
        let hang_up = std::thread::spawn(move || drop(listener.accept()));
        assert!(post_report(&closed, &body(), deadline).is_err());
        hang_up.join().expect("hang up");

        let silent = folder.path().join("silent.sock");
        let listener = UnixListener::bind(&silent).expect("bind");
        let holder = std::thread::spawn(move || {
            let held = listener.accept();
            std::thread::sleep(Duration::from_millis(800));
            drop(held);
        });
        let started = Instant::now();
        let short = started + Duration::from_millis(300);
        assert!(post_report(&silent, &body(), short).is_err());
        assert!(
            started.elapsed() < Duration::from_millis(700),
            "gave up at its deadline"
        );
        holder.join().expect("holder");
    }

    #[test]
    fn a_report_is_posted_as_one_http_request_with_its_json_body() {
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("dux.sock");
        let listener = UnixListener::bind(&path).expect("bind");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut chunk = [0u8; 1024];
            while !String::from_utf8_lossy(&request).contains("\"time_ms\"") {
                let read = stream.read(&mut chunk).expect("read");
                request.extend_from_slice(&chunk[..read]);
            }
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .expect("answer");
            String::from_utf8(request).expect("text")
        });
        let status = post_report(&path, &body(), Instant::now() + Duration::from_secs(2));
        assert_eq!(status.expect("posted"), 204);
        let request = server.join().expect("server");
        assert!(request.starts_with("POST /api/v1/conversation-reports HTTP/1.1\r\n"));
        let (_, json) = request.split_once("\r\n\r\n").expect("a body");
        let sent: SocketReport = serde_json::from_str(json).expect("json");
        assert_eq!(sent, body());
    }
}
