//! Runs one test of this binary again as a child inside a pseudo-terminal, so
//! the child reads a real terminal on stdin and the parent can type into it.
//! The child's test is ignored, so it runs only when a parent asks for it.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use dux_core::pty::PtyClient;

const CHILD_DIR_ENV: &str = "DUX_PTY_CHILD_DIR";

/// How long a child may take to start or to finish; a cold test binary on a
/// loaded machine is slow to start.
const CHILD_LIMIT: Duration = Duration::from_secs(60);

/// How long a dropped parent waits for its child to end by itself.
const DROP_GRACE: Duration = Duration::from_secs(10);

/// The directory the parent gave this child, or `None` when the test is
/// running as itself rather than as a child.
pub(crate) fn child_dir() -> Option<PathBuf> {
    std::env::var_os(CHILD_DIR_ENV).map(PathBuf::from)
}

/// What the child's standard input is. Its controlling terminal is the
/// pseudo-terminal either way.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ChildStdin {
    Terminal,
    DevNull,
    /// A pipe whose writer has already closed.
    ClosedPipe,
}

pub(crate) struct PtyChild {
    pub(crate) dir: tempfile::TempDir,
    client: PtyClient,
}

impl PtyChild {
    /// Start `test` (its full path) as a child, with `setup` written to
    /// `<dir>/setup`, and wait for it to create `<dir>/ready`.
    pub(crate) fn start(test: &str, setup: &str) -> Self {
        Self::start_with_stdin(test, setup, ChildStdin::Terminal)
    }

    /// [`PtyChild::start`] with `stdin` as the child's standard input.
    pub(crate) fn start_with_stdin(test: &str, setup: &str, stdin: ChildStdin) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("setup"), setup).expect("setup file");
        let exe = std::env::current_exe().expect("test binary");
        let (pipe_in, redirect) = match stdin {
            ChildStdin::Terminal => ("", ""),
            ChildStdin::DevNull => ("", " < /dev/null"),
            ChildStdin::ClosedPipe => (": | ", ""),
        };
        let command = format!(
            "{pipe_in}{CHILD_DIR_ENV}='{}' exec '{}' --exact {test} --include-ignored --nocapture \
             --test-threads=1{redirect}",
            dir.path().display(),
            exe.display()
        );
        let client = PtyClient::spawn("sh", &["-c".to_string(), command], dir.path(), 24, 80, 100)
            .expect("spawn the child test");
        let child = Self { dir, client };
        wait_for_file(&child.dir.path().join("ready"), CHILD_LIMIT);
        child
    }

    pub(crate) fn type_bytes(&self, bytes: &[u8]) {
        self.client.write_bytes(bytes).expect("type into the child");
    }

    /// Resize the child's terminal, which sends it SIGWINCH.
    pub(crate) fn resize(&self, rows: u16, cols: u16) {
        self.client.resize(rows, cols).expect("resize the child");
    }

    /// Tell the child to finish and return what it wrote to `<dir>/result`.
    pub(crate) fn finish(mut self) -> String {
        std::fs::write(self.dir.path().join("done"), b"").expect("done marker");
        let result = self.dir.path().join("result");
        wait_for_file(&result, CHILD_LIMIT);
        let report = std::fs::read_to_string(result).expect("result");
        // The child writes its result before it drops its app, and dropping
        // the client ends the child: waiting for it to exit lets the app remove
        // its scratch directory first.
        wait_until(CHILD_LIMIT, "the child test to exit", || {
            self.client.try_wait().is_some()
        });
        report
    }
}

impl Drop for PtyChild {
    /// A parent test that fails before `finish` still lets the child end the
    /// way it does on success: killed, it would never drop its app, and the
    /// scratch directory that app holds would stay in the temporary directory.
    /// A child that does not exit within the grace is killed by the client.
    fn drop(&mut self) {
        let _ = std::fs::write(self.dir.path().join("done"), b"");
        let deadline = Instant::now() + DROP_GRACE;
        while self.client.try_wait().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Wait until `ready` says yes, checking every few milliseconds, and fail the
/// test after `limit`.
pub(crate) fn wait_until(limit: Duration, what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn wait_for_file(path: &Path, limit: Duration) {
    wait_until(limit, &path.display().to_string(), || path.exists());
}

/// Whether crossterm's own event reader holds input, a resize aside: polled
/// last in a child, it finds whatever it kept on dux's behalf, else nothing.
pub(crate) fn crossterm_kept_input() -> bool {
    loop {
        match crossterm::event::poll(Duration::ZERO) {
            Ok(true) => {}
            Ok(false) => return false,
            // On macOS crossterm's reader cannot watch the controlling
            // terminal, so it never starts there and has read nothing.
            Err(_) if cfg!(target_os = "macos") && crate::terminal_input::reads_dev_tty() => {
                return false;
            }
            Err(err) => panic!("poll crossterm's reader: {err}"),
        }
        let event = crossterm::event::read().expect("read crossterm's reader");
        if !matches!(event, crossterm::event::Event::Resize(..)) {
            return true;
        }
    }
}
