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
//! Every connection dux's own code opens to a session database in a scratch directory
//! (the session store's and the web sign-in store's) is known with the thread and line
//! that opened it. Once the removal begins none opens there again, since SQLite would put
//! back the `-wal` and `-shm` files the removal deleted, until the directory is gone and
//! no database is open in it; a directory left behind refuses them for good. The removal
//! waits [`OPEN_WAIT`] for those other threads hold and fails the test naming each one
//! still open; the last one the dropping thread holds removes the directory as it closes,
//! and one still open when the test process ends fails the process, naming it.
//!
//! Background work an engine starts that runs git in a test's folder (see
//! [`admit_background_git`]) must be in a scratch directory, which waits [`WORK_WAIT`]
//! for it to end before the removal and fails the test naming any still running.
//!
//! Use it for the shared fixtures that boot an engine or spawn workers against a
//! directory; a plain `tempfile::tempdir()` is fine where nothing outlives the
//! test's own statements.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

/// How long a drop keeps trying before it gives up and reports the leak.
pub(crate) const REMOVAL_WINDOW: Duration = Duration::from_secs(2);
/// The pause between attempts, long enough for a writer to finish a file.
const RETRY_PAUSE: Duration = Duration::from_millis(25);
/// How long a removal waits for the session databases other threads hold in the
/// directory to close.
pub(crate) const OPEN_WAIT: Duration = Duration::from_secs(10);
/// How long a removal waits for the background git work in the directory to end.
pub(crate) const WORK_WAIT: Duration = Duration::from_secs(10);

/// What stops a worker that writes into a scratch directory: `Err` says why it
/// could not.
type Stop = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// The stops registered for one directory, shared with the list of live directories
/// so a fixture that knows only a path inside it can add one.
type Stops = Arc<Mutex<Vec<Stop>>>;

/// One scratch directory, removed with retries when it drops.
pub struct ScratchDir {
    dir: Option<tempfile::TempDir>,
    /// The directory as created and as the file system resolves it, when the two differ.
    spellings: Vec<PathBuf>,
    stops: Stops,
    open_wait: Duration,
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

    /// Run the stops and answer what failed.
    fn run_stops(&mut self) -> Vec<String> {
        live_dirs().retain(|spelling, _| !self.spellings.contains(spelling));
        let stops = std::mem::take(
            &mut *self
                .stops
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        stops
            .into_iter()
            .rev()
            .filter_map(
                |stop| match std::panic::catch_unwind(std::panic::AssertUnwindSafe(stop)) {
                    Ok(Ok(())) => None,
                    Ok(Err(message)) => Some(message),
                    Err(payload) => Some(panic_message(payload.as_ref())),
                },
            )
            .collect()
    }

    /// Close the session databases, waiting until `deadline` for the ones other threads
    /// hold, and take the directory from `TempDir`, whose own removal is one silent attempt.
    /// Answers the directory to remove now (`None` when the last database the dropping
    /// thread holds removes it) and why the test fails, if it does.
    fn close(&mut self, deadline: Instant) -> (Option<Removal>, Option<String>) {
        let Some(path) = self.dir.take().map(tempfile::TempDir::keep) else {
            return (None, None);
        };
        let removal = Removal {
            spellings: self.spellings.clone(),
            path,
        };
        match close_databases(&removal, deadline) {
            Closed::RemoveNow => (Some(removal), None),
            Closed::RemovedByLastClose => (None, None),
            Closed::StillOpen(message) => (Some(removal), Some(message)),
        }
    }

    /// Test builds of this crate only: waits `wait`, not [`OPEN_WAIT`], for the
    /// databases other threads hold here to close.
    #[cfg(test)]
    fn with_open_wait(mut self, wait: Duration) -> Self {
        self.open_wait = wait;
        self
    }
}

/// Run `stop` before the removal of the live scratch directory holding `path`, as
/// [`ScratchDir::stop_before_removal`] does. Answers `false`, registering nothing,
/// when no live scratch directory holds it.
pub fn stop_before_removal_of(
    path: &Path,
    stop: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> bool {
    let stops = {
        let live = live_dirs();
        path.ancestors()
            .find_map(|folder| live.get(folder).and_then(Weak::upgrade))
    };
    let Some(stops) = stops else {
        return false;
    };
    stops
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Box::new(stop));
    true
}

/// The variable a test sets on a dux binary it starts, whose engine runs in a process
/// that makes no scratch directories.
pub const SPAWNED_BY_A_TEST: &str = "DUX_SPAWNED_BY_A_TEST";

/// Whether this process is a dux binary a test started, not a test process.
pub fn spawned_by_a_test() -> bool {
    std::env::var_os(SPAWNED_BY_A_TEST).is_some()
}

/// Background git work [`admit_background_git`] let start, known until it drops.
#[derive(Debug)]
#[must_use = "a removal waits for the work only while the guard lives"]
pub struct BackgroundGit(u64);

impl Drop for BackgroundGit {
    fn drop(&mut self) {
        works().running.remove(&self.0);
        A_WORK_ENDED.notify_all();
    }
}

/// One piece of background git work and who started it.
struct Work {
    folder: PathBuf,
    what: String,
    thread_name: String,
    at: &'static std::panic::Location<'static>,
}

#[derive(Default)]
struct Works {
    next: u64,
    running: BTreeMap<u64, Work>,
}

static WORKS: LazyLock<Mutex<Works>> = LazyLock::new(Mutex::default);
/// Notified each time a piece of background git work ends.
static A_WORK_ENDED: Condvar = Condvar::new();

fn works() -> MutexGuard<'static, Works> {
    WORKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Records `what`, which runs git in `folder` after the calling code returns, until the
/// guard drops, so the removal of the scratch directory holding `folder` waits for it.
///
/// # Panics
///
/// Panics when `folder` is in the temp directory and no live scratch directory holds it,
/// unless this process is a dux binary a test started.
#[track_caller]
pub fn admit_background_git(folder: &Path, what: &str) -> BackgroundGit {
    let held = {
        let live = live_dirs();
        folder.ancestors().any(|ancestor| {
            live.get(ancestor)
                .is_some_and(|stops| stops.strong_count() > 0)
        })
    };
    assert!(
        held || spawned_by_a_test() || !in_temp_dir(folder),
        "{what} runs git in {} after the call that starts it returns, and that folder is in \
         no test folder: make it with dux_core::test_scratch::ScratchDir, so its removal waits \
         for the work",
        folder.display()
    );
    let thread = std::thread::current();
    let mut works = works();
    let id = works.next;
    works.next += 1;
    works.running.insert(
        id,
        Work {
            folder: folder.to_path_buf(),
            what: what.to_string(),
            thread_name: thread.name().unwrap_or("an unnamed thread").to_string(),
            at: std::panic::Location::caller(),
        },
    );
    BackgroundGit(id)
}

/// Whether `folder` is in the temp directory, under either spelling of it.
fn in_temp_dir(folder: &Path) -> bool {
    static TEMP: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
        let temp = std::env::temp_dir();
        let mut spellings = vec![temp.clone()];
        if let Ok(resolved) = temp.canonicalize()
            && resolved != temp
        {
            spellings.push(resolved);
        }
        spellings
    });
    TEMP.iter().any(|temp| folder.starts_with(temp))
}

/// Wait until `deadline` for the background git work in the directory `spellings` name
/// to end; answers why the test fails when some is still running.
fn wait_for_work(spellings: &[PathBuf], path: &Path, deadline: Instant) -> Option<String> {
    let mut works = works();
    loop {
        let running: Vec<&Work> = works
            .running
            .values()
            .filter(|work| {
                spellings
                    .iter()
                    .any(|folder| work.folder.starts_with(folder))
            })
            .collect();
        if running.is_empty() {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            let named: Vec<String> = running
                .iter()
                .map(|work| {
                    format!(
                        "{} was still running git in {} when the test folder {} was removed, \
                         at the end of the wait for it: thread {} started it at {}",
                        work.what,
                        work.folder.display(),
                        path.display(),
                        work.thread_name,
                        work.at
                    )
                })
                .collect();
            return Some(named.join("\n"));
        }
        works = A_WORK_ENDED
            .wait_timeout(works, deadline - now)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
}

/// The live scratch directories, by each spelling, with their stops.
type LiveDirs = HashMap<PathBuf, Weak<Mutex<Vec<Stop>>>>;

fn live_dirs() -> MutexGuard<'static, LiveDirs> {
    static LIVE: LazyLock<Mutex<LiveDirs>> = LazyLock::new(Mutex::default);
    LIVE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// What closing a directory's session databases left to do.
enum Closed {
    /// None is open: remove the directory now.
    RemoveNow,
    /// Only the dropping thread holds some, and the last of them to close removes it.
    RemovedByLastClose,
    /// Other threads still hold some after the wait; the sentence names each.
    StillOpen(String),
}

/// The session databases open in test folders, and the scratch directories being removed.
#[derive(Default)]
struct Databases {
    next: u64,
    open: BTreeMap<u64, OpenDb>,
    /// Every spelling of each scratch directory whose removal has begun and that is
    /// not known to be gone with no database open in it.
    closing: HashSet<PathBuf>,
    /// Directories to remove once no database is open in any of their spellings.
    owed: Vec<Removal>,
    /// The spellings of removed directories in which a database was still open, refused
    /// until the last of those closes.
    removed_while_open: Vec<Vec<PathBuf>>,
}

/// A scratch directory taken from its guard to be removed.
struct Removal {
    /// The directory as created and as the file system resolves it, when the two differ.
    spellings: Vec<PathBuf>,
    path: PathBuf,
}

/// One open session database and who opened it.
struct OpenDb {
    path: PathBuf,
    thread: std::thread::ThreadId,
    thread_name: String,
    at: &'static std::panic::Location<'static>,
}

impl OpenDb {
    fn is_in(&self, spellings: &[PathBuf]) -> bool {
        spellings.iter().any(|folder| self.path.starts_with(folder))
    }
}

static DATABASES: LazyLock<Mutex<Databases>> = LazyLock::new(Mutex::default);
/// Notified each time a session database closes.
static A_DATABASE_CLOSED: Condvar = Condvar::new();

fn databases() -> MutexGuard<'static, Databases> {
    DATABASES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A session database open at `path`, known until the guard drops; the caller drops
/// it after the connection has closed.
///
/// # Errors
///
/// Fails when a scratch directory holding `path` is being removed, was left behind, or
/// was removed while a session database in it stays open.
pub fn admit_session_db(
    path: &Path,
    at: &'static std::panic::Location<'static>,
) -> Result<OpenSessionDb, String> {
    let mut dbs = databases();
    if let Some(folder) = path
        .ancestors()
        .find(|folder| dbs.closing.contains(*folder))
    {
        return Err(format!(
            "the test folder {} is being removed or was left behind, so the session database \
             in it is not opened again",
            folder.display()
        ));
    }
    let id = dbs.next;
    dbs.next += 1;
    let thread = std::thread::current();
    dbs.open.insert(
        id,
        OpenDb {
            path: path.to_path_buf(),
            thread: thread.id(),
            thread_name: thread.name().unwrap_or("an unnamed thread").to_string(),
            at,
        },
    );
    Ok(OpenSessionDb(id))
}

/// A session database [`admit_session_db`] let open.
#[derive(Debug)]
pub struct OpenSessionDb(u64);

impl Drop for OpenSessionDb {
    fn drop(&mut self) {
        let due: Vec<Removal> = {
            let mut dbs = databases();
            dbs.open.remove(&self.0);
            let Databases {
                open,
                owed,
                closing,
                removed_while_open,
                ..
            } = &mut *dbs;
            removed_while_open.retain(|spellings| {
                let still_open = open.values().any(|db| db.is_in(spellings));
                if !still_open {
                    for spelling in spellings {
                        closing.remove(spelling);
                    }
                }
                still_open
            });
            let (due, still_owed) = std::mem::take(owed)
                .into_iter()
                .partition(|removal| !open.values().any(|db| db.is_in(&removal.spellings)));
            *owed = still_owed;
            due
        };
        A_DATABASE_CLOSED.notify_all();
        if !due.is_empty() {
            remove_all_by(&due, Instant::now() + REMOVAL_WINDOW);
        }
    }
}

/// Refuse every new session database in the directory `removal` names, wait until
/// `deadline` for the ones other threads hold to close, and say what is left to do.
fn close_databases(removal: &Removal, deadline: Instant) -> Closed {
    let Removal { spellings, path } = removal;
    let this_thread = std::thread::current().id();
    let mut dbs = databases();
    dbs.closing.extend(spellings.iter().cloned());
    loop {
        let held_elsewhere: Vec<&OpenDb> = dbs
            .open
            .values()
            .filter(|db| db.is_in(spellings) && db.thread != this_thread)
            .collect();
        if held_elsewhere.is_empty() {
            break;
        }
        let now = Instant::now();
        if now >= deadline {
            let held: Vec<String> = held_elsewhere
                .iter()
                .map(|db| {
                    format!(
                        "the session database {} was still open when the test folder {} was \
                         removed, at the end of the wait for it: thread {} opened it at {}",
                        db.path.display(),
                        path.display(),
                        db.thread_name,
                        db.at
                    )
                })
                .collect();
            return Closed::StillOpen(held.join("\n"));
        }
        dbs = A_DATABASE_CLOSED
            .wait_timeout(dbs, deadline - now)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0;
    }
    if dbs.open.values().any(|db| db.is_in(spellings)) {
        dbs.owed.push(Removal {
            spellings: spellings.clone(),
            path: path.clone(),
        });
        drop(dbs);
        fail_the_process_for_folders_still_owed_at_exit();
        Closed::RemovedByLastClose
    } else {
        Closed::RemoveNow
    }
}

/// Registers, once per process, [`fail_for_folders_still_owed`] to run as the process exits.
fn fail_the_process_for_folders_still_owed_at_exit() {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        // SAFETY: the handler is a plain `extern "C"` function that lives as long as the
        // process and does not unwind.
        if unsafe { libc::atexit(fail_for_folders_still_owed) } != 0 {
            let _ = writeln!(
                std::io::stderr().lock(),
                "a test folder whose session database outlives the test process would go \
                 unreported: its exit handler could not be registered"
            );
        }
    });
}

/// Ends the process with status 1, naming each session database still open, when a
/// folder waiting for its last database to close is still there as the process exits.
extern "C" fn fail_for_folders_still_owed() {
    let dbs = databases();
    let left: Vec<String> = dbs
        .owed
        .iter()
        .flat_map(|removal| {
            dbs.open
                .values()
                .filter(|db| db.is_in(&removal.spellings))
                .map(|db| {
                    format!(
                        "test scratch directory {} was left behind: the session database {} \
                         was still open when the test process ended; thread {} opened it at {}",
                        removal.path.display(),
                        db.path.display(),
                        db.thread_name,
                        db.at
                    )
                })
        })
        .collect();
    if left.is_empty() {
        return;
    }
    let _ = writeln!(std::io::stderr().lock(), "{}", left.join("\n"));
    // SAFETY: `_exit` ends the process at once, which an exit handler may do and `exit` may not.
    unsafe { libc::_exit(1) };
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
        let mut spellings = vec![dir.path().to_path_buf()];
        if let Ok(resolved) = dir.path().canonicalize()
            && resolved != dir.path()
        {
            spellings.push(resolved);
        }
        let stops = Stops::default();
        let mut live = live_dirs();
        for spelling in &spellings {
            live.insert(spelling.clone(), Arc::downgrade(&stops));
        }
        drop(live);
        Self {
            dir: Some(dir),
            spellings,
            stops,
            open_wait: OPEN_WAIT,
        }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let mut failures = self.run_stops();
        if let Some(dir) = &self.dir {
            failures.extend(wait_for_work(
                &self.spellings,
                dir.path(),
                Instant::now() + WORK_WAIT,
            ));
        }
        let (removal, failed) = self.close(Instant::now() + self.open_wait);
        failures.extend(failed);
        remove_all_by(removal.as_slice(), Instant::now() + REMOVAL_WINDOW);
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
        let mut failures: Vec<String> = self.0.iter_mut().flat_map(ScratchDir::run_stops).collect();
        let work_deadline = Instant::now() + WORK_WAIT;
        failures.extend(
            self.0
                .iter()
                .filter_map(|dir| wait_for_work(&dir.spellings, dir.path(), work_deadline)),
        );
        let open_wait = self
            .0
            .iter()
            .map(|dir| dir.open_wait)
            .max()
            .unwrap_or_default();
        let deadline = Instant::now() + open_wait;
        let mut removals = Vec::new();
        for dir in &mut self.0 {
            let (removal, failed) = dir.close(deadline);
            removals.extend(removal);
            failures.extend(failed);
        }
        remove_all_by(&removals, Instant::now() + REMOVAL_WINDOW);
        fail_for(&failures);
    }
}

/// Try every directory each round until all are gone or `deadline` passes, naming what is
/// left on stderr. A directory refuses session databases until it is gone with none open in it.
fn remove_all_by(removals: &[Removal], deadline: Instant) {
    let mut pending: Vec<PathBuf> = removals
        .iter()
        .map(|removal| removal.path.clone())
        .collect();
    remove_paths_by(&mut pending, deadline);
    let mut dbs = databases();
    for removal in removals {
        if pending.contains(&removal.path) {
            continue;
        }
        if dbs.open.values().any(|db| db.is_in(&removal.spellings)) {
            dbs.removed_while_open.push(removal.spellings.clone());
            continue;
        }
        for spelling in &removal.spellings {
            dbs.closing.remove(spelling);
        }
    }
}

fn remove_paths_by(pending: &mut Vec<PathBuf>, deadline: Instant) {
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

    /// Background git work that writes into its folder late, as a fetch writes
    /// `FETCH_HEAD`, has written before the removal starts and goes with the folder.
    #[test]
    fn a_removal_waits_for_the_background_git_work_in_its_folder() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let repo = path.join("repo").join(".git");
        std::fs::create_dir_all(&repo).unwrap();
        let work = admit_background_git(&repo, "a fetch");
        let fetch = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let wrote = std::fs::write(repo.join("FETCH_HEAD"), b"");
            drop(work);
            wrote
        });
        drop(guard);
        fetch
            .join()
            .expect("the fetch finished")
            .expect("the fetch wrote into its folder before the removal");
        assert!(!path.exists(), "{} outlived its guard", path.display());
    }

    /// Background git work in a temporary folder no scratch directory holds fails
    /// the test that starts it, however quickly the work would have ended.
    #[test]
    fn background_git_in_a_folder_no_scratch_directory_holds_fails_the_test() {
        let plain = tempfile::tempdir().unwrap();
        let admitted = std::panic::catch_unwind(|| admit_background_git(plain.path(), "a fetch"));
        let message = panic_message(admitted.expect_err("the work was let start").as_ref());
        assert!(
            message.contains(&plain.path().display().to_string()),
            "{message}"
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

    /// A session database another thread still holds when the wait for it ends
    /// fails the test, naming the thread and the line that opened it, and no
    /// database opens in the folder while that one stays open.
    #[test]
    fn a_database_another_thread_still_holds_fails_the_test_naming_who_opened_it() {
        let guard = ScratchDir::new().with_open_wait(Duration::from_millis(200));
        let path = guard.path().to_path_buf();
        let db = path.join("sessions.sqlite3");
        let (opened_tx, opened_rx) = mpsc::channel();
        let (close_tx, close_rx) = mpsc::channel::<()>();
        let held = db.clone();
        let holder = std::thread::Builder::new()
            .name("the-holder".to_string())
            .spawn(move || {
                let store = crate::storage::SessionStore::open(&held).expect("open");
                let _ = opened_tx.send(line!() - 1);
                let _ = close_rx.recv();
                drop(store);
            })
            .expect("spawn the holder");
        let line = opened_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the holder opened its database");

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(guard)));
        let late = db.clone();
        let refused = std::thread::spawn(move || {
            crate::storage::SessionStore::open_live(&late)
                .err()
                .map(|err| err.to_string())
        })
        .join()
        .expect("the late opener ended");
        let _ = close_tx.send(());
        holder.join().expect("the holder ended");

        let message = panic_message(
            outcome
                .expect_err("the held database fails the test")
                .as_ref(),
        );
        assert!(message.contains(&db.display().to_string()), "{message}");
        assert!(message.contains("thread the-holder"), "{message}");
        assert!(
            message.contains(&format!("src/test_scratch.rs:{line}:")),
            "{message}"
        );
        assert!(
            refused
                .as_deref()
                .is_some_and(|err| err.contains("is being removed")),
            "{refused:?}"
        );
        assert!(!path.exists(), "the folder outlived the failure");
        assert!(
            admit_session_db(&db, std::panic::Location::caller()).is_ok(),
            "a folder that is gone is still refused after its last database closed"
        );
    }

    /// A folder the removal gave up on is still there, so no session database opens in it.
    #[test]
    fn a_folder_left_behind_refuses_every_session_database() {
        // Root ignores directory permissions, so nothing would be stuck.
        if std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|out| out.stdout.starts_with(b"0\n"))
        {
            return;
        }
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let sub = path.join("locked");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("file"), b"x").unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();

        drop(guard);
        let admitted = admit_session_db(
            &path.join("sessions.sqlite3"),
            std::panic::Location::caller(),
        );

        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_dir_all(&path).unwrap();
        assert!(
            admitted
                .as_ref()
                .is_err_and(|err| err.contains("is being removed")),
            "{admitted:?}"
        );
    }

    /// A session database the dropping thread holds, as an engine declared before
    /// its folder does, keeps the folder until it closes, and no other database
    /// opens there meanwhile.
    #[test]
    fn a_database_the_dropping_thread_holds_is_closed_before_its_folder_goes() {
        let guard = ScratchDir::new();
        let path = guard.path().to_path_buf();
        let db = path.join("sessions.sqlite3");
        let store = crate::storage::SessionStore::open(&db).expect("open");

        drop(guard);
        assert!(path.exists(), "the folder went while its database was open");
        let late = db.clone();
        let refused = std::thread::spawn(move || {
            crate::storage::SessionStore::open_live(&late)
                .err()
                .map(|err| err.to_string())
        })
        .join()
        .expect("the late opener ended");
        assert!(
            refused
                .as_deref()
                .is_some_and(|err| err.contains("is being removed")),
            "{refused:?}"
        );

        drop(store);
        assert!(!path.exists(), "the folder outlived its last database");
        assert!(
            admit_session_db(&db, std::panic::Location::caller()).is_ok(),
            "a removed folder's path is still refused"
        );
    }

    /// Held together, folders whose databases other threads still hold wait for them
    /// against one shared deadline, not one wait each.
    #[test]
    fn several_folders_with_databases_held_elsewhere_share_one_wait() {
        let wait = Duration::from_secs(1);
        let (close_tx, close_rx) = mpsc::channel::<()>();
        let close_rx = Arc::new(Mutex::new(close_rx));
        let mut dirs = ScratchDirs::new();
        let mut holders = Vec::new();
        for _ in 0..3 {
            let dir = ScratchDir::new().with_open_wait(wait);
            let db = dir.path().join("sessions.sqlite3");
            let (opened_tx, opened_rx) = mpsc::channel();
            let close_rx = Arc::clone(&close_rx);
            holders.push(std::thread::spawn(move || {
                let store = crate::storage::SessionStore::open(&db).expect("open");
                let _ = opened_tx.send(());
                let _ = close_rx.lock().expect("the receiver").recv();
                drop(store);
            }));
            opened_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("the holder opened its database");
            dirs.push(dir);
        }

        let started = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(dirs)));
        let elapsed = started.elapsed();
        drop(close_tx);
        for holder in holders {
            holder.join().expect("the holder ended");
        }

        assert!(outcome.is_err(), "the held databases fail the test");
        assert!(
            elapsed < wait + wait / 2,
            "three folders waited {elapsed:?}, more than one shared wait of {wait:?}"
        );
    }

    const HOLD_PAST_EXIT_ENV: &str = "DUX_TEST_HOLD_A_DATABASE_PAST_EXIT";

    /// A database opened on the dropping thread and then held by a thread that never
    /// closes it keeps its folder past the test, so the test process fails as it ends,
    /// naming the database and the folder.
    #[test]
    fn a_database_still_open_when_the_process_ends_fails_the_process() {
        let parent = ScratchDir::new();
        let out = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "test_scratch::tests::hold_a_database_past_the_end_of_the_process",
                "--ignored",
            ])
            .env("TMPDIR", parent.path())
            .env(HOLD_PAST_EXIT_ENV, "1")
            .output()
            .expect("run the helper process");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("was left behind")
                && stderr.contains("sessions.sqlite3 was still open when the test process ended"),
            "{stderr}"
        );
    }

    /// Run only by `a_database_still_open_when_the_process_ends_fails_the_process`, in a
    /// process of its own.
    #[test]
    #[ignore = "helper process for a_database_still_open_when_the_process_ends_fails_the_process"]
    fn hold_a_database_past_the_end_of_the_process() {
        if std::env::var_os(HOLD_PAST_EXIT_ENV).is_none() {
            return;
        }
        let guard = ScratchDir::new();
        let store = crate::storage::SessionStore::open(&guard.path().join("sessions.sqlite3"))
            .expect("open");
        std::thread::spawn(move || {
            let _store = store;
            loop {
                std::thread::park();
            }
        });
        drop(guard);
    }
}
