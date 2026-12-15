//! Scratch directories for tests that leave background work running.
//!
//! Tests leave worker threads running that nobody joins (a dispatch running a
//! subprocess, a config write, an engine actor still draining), so one may still
//! be writing into its directory at the moment the test's guard drops. A single
//! `remove_dir_all` then loses the race with ENOTEMPTY and `TempDir` swallows the
//! error, leaving the directory behind in the temp directory. [`ScratchDir`]
//! retries for a bounded window instead. The window is a heuristic, not a
//! guarantee: a worker still writing after it closes wins, and the guard then
//! names the leftover path on stderr, so a leak is visible rather than silent.
//!
//! A worker a test can stop is stopped through [`ScratchDir::stop_before_removal`],
//! before the first removal attempt. A stop that fails does not keep the other
//! stops or the removal from running; the drop then fails the test with what it said.
//!
//! Use it for the shared fixtures that boot an engine or spawn workers against a
//! directory; a plain `tempfile::tempdir()` is fine where nothing outlives the
//! test's own statements.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a drop keeps trying before it gives up and reports the leak.
pub(crate) const REMOVAL_WINDOW: Duration = Duration::from_secs(2);
/// The pause between attempts, long enough for a writer to finish a file.
const RETRY_PAUSE: Duration = Duration::from_millis(25);

/// What stops a worker that writes into a scratch directory: `Err` says why it
/// could not.
type Stop = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// One scratch directory, removed with retries when it drops.
pub struct ScratchDir {
    dir: Option<tempfile::TempDir>,
    stops: Mutex<Vec<Stop>>,
}

impl std::fmt::Debug for ScratchDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScratchDir")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl ScratchDir {
    /// A fresh directory in the system temp directory.
    ///
    /// # Panics
    ///
    /// Panics when the directory cannot be created.
    pub fn new() -> Self {
        Self::from(tempfile::tempdir().expect("create a test scratch directory"))
    }

    /// The directory's path.
    ///
    /// # Panics
    ///
    /// Never: a live scratch directory always holds its directory.
    pub fn path(&self) -> &Path {
        self.dir
            .as_ref()
            .expect("a live scratch dir always holds its directory")
            .path()
    }

    /// Run `stop` when this directory drops, before its first removal attempt,
    /// also while a test unwinds. Last registered runs first. A stop that returns
    /// `Err` or panics does not keep the others or the removal from running; the
    /// drop then fails the test with its message, unless the test is already
    /// unwinding, when the message goes to stderr.
    ///
    /// # Panics
    ///
    /// Never: the list of stops is only locked here and in the drop.
    pub fn stop_before_removal(&self, stop: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.stops
            .lock()
            .expect("the stops are never held across a panic")
            .push(Box::new(stop));
    }

    /// Run the registered stops, then hand the directory over to the caller's
    /// removal: `TempDir`'s own single, silent attempt must not run. Answers the
    /// directory and what the stops that failed said.
    fn finish(&mut self) -> (Option<PathBuf>, Vec<String>) {
        let stops = std::mem::take(
            self.stops
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        let failures = stops
            .into_iter()
            .rev()
            .filter_map(
                |stop| match std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop)) {
                    Ok(Ok(())) => None,
                    Ok(Err(message)) => Some(message),
                    Err(payload) => Some(panic_message(payload.as_ref())),
                },
            )
            .collect();
        (self.dir.take().map(tempfile::TempDir::keep), failures)
    }
}

/// What a panic said, for a stop that panicked instead of returning `Err`.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap_or_else(|| "a stop panicked".to_string())
}

/// Fails the test that owned the directories when a stop failed: a panic after the
/// removal, which would abort the process if the test were already unwinding, so
/// then the message goes to stderr.
fn fail_for(failures: &[String]) {
    if failures.is_empty() {
        return;
    }
    let message = failures.join("\n");
    if std::thread::panicking() {
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    } else {
        panic!("{message}");
    }
}

impl Default for ScratchDir {
    fn default() -> Self {
        Self::new()
    }
}

impl From<tempfile::TempDir> for ScratchDir {
    fn from(dir: tempfile::TempDir) -> Self {
        Self {
            dir: Some(dir),
            stops: Mutex::new(Vec::new()),
        }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let (path, failures) = self.finish();
        if let Some(path) = path {
            remove_all_by(vec![path], Instant::now() + REMOVAL_WINDOW);
        }
        fail_for(&failures);
    }
}

/// Several scratch directories owned together (a test app's config root and the
/// repositories a test hands it), removed against ONE shared deadline, so a
/// fixture holding N of them waits at most one window rather than N.
#[derive(Default, Debug)]
pub struct ScratchDirs(Vec<ScratchDir>);

impl ScratchDirs {
    /// No directories yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a directory to remove with the rest.
    pub fn push(&mut self, dir: impl Into<ScratchDir>) {
        self.0.push(dir.into());
    }
}

impl<D: Into<ScratchDir>> From<D> for ScratchDirs {
    fn from(dir: D) -> Self {
        let mut dirs = Self::new();
        dirs.push(dir);
        dirs
    }
}

impl Drop for ScratchDirs {
    fn drop(&mut self) {
        let mut paths = Vec::new();
        let mut failures = Vec::new();
        for dir in &mut self.0 {
            let (path, failed) = dir.finish();
            paths.extend(path);
            failures.extend(failed);
        }
        remove_all_by(paths, Instant::now() + REMOVAL_WINDOW);
        fail_for(&failures);
    }
}

/// Try every path each round until all are gone or `deadline` passes, then name
/// whatever is left on stderr.
fn remove_all_by(mut pending: Vec<PathBuf>, deadline: Instant) {
    loop {
        let mut last_errors = Vec::new();
        pending.retain(|path| match std::fs::remove_dir_all(path) {
            Ok(()) => false,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(err) => {
                last_errors.push(err);
                true
            }
        });
        if pending.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            for (path, err) in pending.iter().zip(last_errors) {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "test scratch directory {} was left behind: {err}",
                    path.display()
                );
            }
            return;
        }
        std::thread::sleep(RETRY_PAUSE);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;

    use super::*;

    /// A worker still writing into a scratch directory when its guard drops
    /// must not leave the directory behind.
    #[test]
    fn a_scratch_dir_is_removed_while_a_worker_is_still_writing_into_it() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let (first_write_tx, first_write_rx) = mpsc::channel();
        let writer_path = path.clone();
        let writer = std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_millis(300);
            let mut n = 0u64;
            while Instant::now() < until {
                if std::fs::write(writer_path.join(format!("f{n}")), b"x").is_ok() && n == 0 {
                    let _ = first_write_tx.send(());
                }
                n += 1;
            }
        });
        first_write_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the writer started");
        drop(guard);
        writer.join().expect("the writer finished");
        assert!(
            !path.exists(),
            "the scratch directory {} outlived its guard",
            path.display()
        );
    }

    /// A stop registered for a directory has finished before the first removal
    /// attempt, and still runs when the test unwinds from a panic.
    #[test]
    fn a_stop_runs_before_the_directory_is_removed_even_when_the_test_panics() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let (seen_tx, seen_rx) = mpsc::channel();
        let stop_path = path.clone();
        guard.stop_before_removal(move || {
            let _ = seen_tx.send(stop_path.exists());
            Ok(())
        });
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("the test fails part-way");
        }));
        assert!(unwound.is_err(), "the closure must panic");
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)),
            Ok(true),
            "the stop must run while the directory still exists"
        );
        assert!(!path.exists(), "the directory is removed after the stop");
    }

    /// A stop that fails does not keep the other stops from running or the
    /// directory from being removed, and the test still fails with its message.
    #[test]
    fn a_failing_stop_leaves_the_others_run_the_folder_removed_and_the_test_failing() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let (ran_tx, ran_rx) = mpsc::channel();
        guard.stop_before_removal(move || {
            let _ = ran_tx.send("the stop registered first");
            Ok(())
        });
        guard.stop_before_removal(|| Err("the stop registered last failed".to_string()));

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(guard)));

        let payload = outcome.expect_err("a failed stop fails the test");
        let message = panic_message(payload.as_ref());
        assert!(
            message.contains("the stop registered last failed"),
            "{message}"
        );
        assert_eq!(ran_rx.try_recv(), Ok("the stop registered first"));
        assert!(!path.exists(), "the directory outlived its failed stop");
    }

    /// A stop that panics is treated as one that failed, and a failed stop of a
    /// test that is already unwinding does not abort the process with a second panic.
    #[test]
    fn a_panicking_stop_fails_the_test_and_an_unwinding_test_keeps_its_own_message() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        guard.stop_before_removal(|| panic!("the stop panicked"));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(guard)));
        let message = panic_message(
            outcome
                .expect_err("a panicking stop fails the test")
                .as_ref(),
        );
        assert!(message.contains("the stop panicked"), "{message}");
        assert!(!path.exists());

        let guard = ScratchDir::new();
        guard.stop_before_removal(|| Err("the stop failed".to_string()));
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _guard = guard;
            panic!("the test failed first");
        }));
        let message = panic_message(outcome.expect_err("the test panicked").as_ref());
        assert_eq!(message, "the test failed first");
    }

    /// Held together, a failing stop on one folder does not keep the stops of the
    /// others from running or any folder from being removed, and the test fails
    /// with the message.
    #[test]
    fn a_failing_stop_in_a_group_leaves_the_others_run_every_folder_removed_and_the_test_failing() {
        let first = ScratchDir::new();
        let failing = ScratchDir::new();
        let last = ScratchDir::new();
        let paths = [
            first.path().to_path_buf(),
            failing.path().to_path_buf(),
            last.path().to_path_buf(),
        ];
        let (ran_tx, ran_rx) = mpsc::channel();
        for (name, dir) in [("first", &first), ("last", &last)] {
            let ran_tx = ran_tx.clone();
            dir.stop_before_removal(move || {
                let _ = ran_tx.send(name);
                Ok(())
            });
        }
        failing.stop_before_removal(|| Err("the middle folder's stop failed".to_string()));
        let mut dirs = ScratchDirs::new();
        dirs.push(first);
        dirs.push(failing);
        dirs.push(last);

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(dirs)));

        let message = panic_message(outcome.expect_err("a failed stop fails the test").as_ref());
        assert!(
            message.contains("the middle folder's stop failed"),
            "{message}"
        );
        let ran: Vec<_> = ran_rx.try_iter().collect();
        assert_eq!(ran, ["first", "last"]);
        for path in &paths {
            assert!(!path.exists(), "{} outlived the group", path.display());
        }
    }

    /// A directory nothing can remove (a read-only subdirectory holding a file)
    /// is the worst case for the window. Several of them held together must
    /// cost ONE window, not one each.
    #[test]
    fn several_stuck_directories_share_one_removal_deadline() {
        // Root ignores directory permissions, so nothing would be stuck.
        if std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| out.stdout.starts_with(b"0\n"))
        {
            return;
        }
        let mut dirs = ScratchDirs::new();
        let mut locked = Vec::new();
        for _ in 0..3 {
            let dir = ScratchDir::new();
            let sub = dir.path().join("locked");
            std::fs::create_dir(&sub).unwrap();
            std::fs::write(sub.join("file"), b"x").unwrap();
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
            locked.push((dir.path().to_path_buf(), sub));
            dirs.push(dir);
        }

        let started = Instant::now();
        drop(dirs);
        let elapsed = started.elapsed();

        for (root, sub) in &locked {
            std::fs::set_permissions(sub, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::remove_dir_all(root).unwrap();
        }
        assert!(
            elapsed < REMOVAL_WINDOW + REMOVAL_WINDOW / 2,
            "three stuck directories took {elapsed:?}, more than one shared window"
        );
    }
}
