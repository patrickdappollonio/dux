//! Questions about folders that may never answer, such as a folder on a network
//! drive that stopped responding: each is asked on a thread of its own, and the
//! asker waits only until a deadline.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

/// How long a start of dux waits for the answers about the folders it knows
/// before it goes on without the ones that have not answered.
pub const START_WAIT: Duration = Duration::from_secs(2);

/// What a question asked with [`ask_each`] came back with by its deadline.
#[derive(Debug)]
pub enum Asked<T> {
    /// The folder answered in time.
    Answered(T),
    /// The folder had not answered by the deadline.
    Waiting(LateAnswer<T>),
}

/// The answer of a folder that missed its deadline, still on its way.
#[derive(Debug)]
pub struct LateAnswer<T>(Receiver<T>);

/// Where a [`LateAnswer`] stands.
#[derive(Debug, PartialEq, Eq)]
pub enum Late<T> {
    /// The folder answered.
    Answered(T),
    /// The folder has not answered yet.
    Waiting,
    /// No answer will ever come: the question could not be asked, or it panicked.
    Never,
}

impl<T> LateAnswer<T> {
    /// An answer that will never come, as when its look could not start.
    #[cfg(test)]
    pub(crate) fn never() -> Self {
        Self(mpsc::channel().1)
    }

    /// The answer, when it has come. Never blocks.
    pub fn take(&self) -> Late<T> {
        match self.0.try_recv() {
            Ok(answer) => Late::Answered(answer),
            Err(TryRecvError::Empty) => Late::Waiting,
            Err(TryRecvError::Disconnected) => Late::Never,
        }
    }
}

/// Ask `question` about each of `folders` at once, each on a detached thread of
/// its own that nothing joins, and wait up to `wait` for all of them. Answers
/// come back in the order of `folders`. A folder whose answer misses the
/// deadline is unanswered (see [`unanswered_folder_holding`]) until it comes.
pub fn ask_each<T, F>(folders: Vec<PathBuf>, wait: Duration, question: F) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(&Path) -> T + Send + Sync + 'static,
{
    ask(folders, wait, Reach::InTheQuestion, question)
}

/// [`ask_each`] where only reaching each folder is held to `wait`: a folder
/// reached in time is waited for until `question` answers, however long that takes.
pub fn ask_each_reached<T, F>(folders: Vec<PathBuf>, wait: Duration, question: F) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(&Path) -> T + Send + Sync + 'static,
{
    ask(folders, wait, Reach::First, question)
}

/// Ask `question` about each of `folders`, each on a detached thread of its
/// own, and return at once with the answers still on their way, in the order of
/// `folders`. Nothing waits, so no folder counts as unanswered.
pub fn ask_each_later<T, F>(folders: Vec<PathBuf>, question: F) -> Vec<LateAnswer<T>>
where
    T: Send + 'static,
    F: Fn(&Path) -> T + Send + Sync + 'static,
{
    let question = std::sync::Arc::new(question);
    folders
        .into_iter()
        .map(|folder| {
            let (tx, rx) = mpsc::channel();
            let question = std::sync::Arc::clone(&question);
            let spawned = std::thread::Builder::new()
                .name("dux-folder-look".to_string())
                .spawn(move || {
                    reach_disk(&folder);
                    let _ = tx.send(question(&folder));
                });
            if let Err(err) = spawned {
                crate::logger::error(&format!("could not start a look at a folder: {err}"));
            }
            LateAnswer(rx)
        })
        .collect()
}

/// Whether reaching a folder is a step of its own before the question.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    First,
    InTheQuestion,
}

fn ask<T, F>(folders: Vec<PathBuf>, wait: Duration, reach: Reach, question: F) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(&Path) -> T + Send + Sync + 'static,
{
    let question = std::sync::Arc::new(question);
    let asks: Vec<(PathBuf, Ask, Receiver<()>, Receiver<T>)> = folders
        .into_iter()
        .map(|folder| {
            let (reached_tx, reached_rx) = mpsc::channel();
            let (tx, rx) = mpsc::channel();
            let ask = Ask::new();
            let question = std::sync::Arc::clone(&question);
            let (thread_folder, thread_ask) = (folder.clone(), ask.clone());
            let spawned = std::thread::Builder::new()
                .name("dux-folder-look".to_string())
                .spawn(move || {
                    let folder = thread_folder;
                    reach_disk(&folder);
                    if reach == Reach::First {
                        let _ = std::fs::metadata(&folder);
                        thread_ask.heard();
                        let _ = reached_tx.send(());
                        let _ = tx.send(question(&folder));
                    } else {
                        let answer = question(&folder);
                        thread_ask.heard();
                        let _ = reached_tx.send(());
                        let _ = tx.send(answer);
                    }
                });
            if let Err(err) = spawned {
                crate::logger::error(&format!(
                    "could not start a look at a folder, so dux treats it as not answering: {err}"
                ));
            }
            (folder, ask, reached_rx, rx)
        })
        .collect();
    let deadline = Instant::now() + wait;
    asks.into_iter()
        .map(|(folder, ask, reached, rx)| {
            let left = deadline.saturating_duration_since(Instant::now());
            match reached.recv_timeout(left) {
                Ok(()) => match rx.recv() {
                    Ok(answer) => Asked::Answered(answer),
                    Err(_) => Asked::Waiting(LateAnswer(rx)),
                },
                Err(RecvTimeoutError::Timeout) => {
                    ask.unanswered(folder);
                    Asked::Waiting(LateAnswer(rx))
                }
                Err(RecvTimeoutError::Disconnected) => Asked::Waiting(LateAnswer(rx)),
            }
        })
        .collect()
}

/// The folders whose look missed its deadline and has not answered since,
/// each with the look that waits on it.
static UNANSWERED: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

fn unanswered() -> std::sync::MutexGuard<'static, Vec<(PathBuf, u64)>> {
    UNANSWERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One look at one folder, as [`UNANSWERED`] tracks it.
#[derive(Clone)]
struct Ask {
    id: u64,
    heard: std::sync::Arc<AtomicBool>,
}

impl Ask {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            heard: std::sync::Arc::new(AtomicBool::new(false)),
        }
    }

    /// The folder answered: it is no longer unanswered for this look.
    fn heard(&self) {
        let mut unanswered = unanswered();
        self.heard.store(true, Ordering::SeqCst);
        unanswered.retain(|(_, id)| *id != self.id);
    }

    /// The deadline passed: `folder` is unanswered until this look hears it.
    fn unanswered(&self, folder: PathBuf) {
        let mut unanswered = unanswered();
        if !self.heard.load(Ordering::SeqCst) {
            unanswered.push((folder, self.id));
        }
    }
}

/// The folder that is `path` or holds it whose look missed its deadline and has
/// not answered since, compared as written. Reads nothing from disk, so a
/// caller asks it before anything that would wait for such a folder.
pub fn unanswered_folder_holding(path: &Path) -> Option<PathBuf> {
    let path: PathBuf = path.components().collect();
    unanswered()
        .iter()
        .map(|(folder, _)| folder.components().collect::<PathBuf>())
        .find(|folder| path.starts_with(folder))
}

#[cfg(any(test, feature = "test-support"))]
mod silent {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex};

    /// The folders made silent, and those made slow to read.
    static HELD: Mutex<(Vec<PathBuf>, Vec<PathBuf>)> = Mutex::new((Vec::new(), Vec::new()));
    static SPOKE: Condvar = Condvar::new();

    fn wait_while(folder: &Path, held: impl Fn(&(Vec<PathBuf>, Vec<PathBuf>)) -> &Vec<PathBuf>) {
        let mut guard = HELD
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while held(&guard).iter().any(|dead| folder.starts_with(dead)) {
            guard = SPOKE
                .wait(guard)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub(super) fn reach_disk(folder: &Path) {
        wait_while(folder, |held| &held.0);
    }

    pub(super) fn read_slowly(folder: &Path) {
        wait_while(folder, |held| &held.1);
    }

    /// Stands in for a drive that stopped answering at `folder`: every
    /// [`super::reach_disk`] at it or inside it waits until the guard drops.
    #[must_use]
    pub fn silence(folder: &Path) -> Silenced {
        HELD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
            .push(folder.to_path_buf());
        Silenced(folder.to_path_buf(), false)
    }

    /// Stands in for a folder that is reached at once but slow to read: every
    /// [`super::read_folder`] of it waits until the guard drops.
    #[must_use]
    pub fn slow(folder: &Path) -> Silenced {
        HELD.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1
            .push(folder.to_path_buf());
        Silenced(folder.to_path_buf(), true)
    }

    /// A folder made silent by [`silence`] or slow by [`slow`]; it answers
    /// again when this drops.
    #[derive(Debug)]
    pub struct Silenced(PathBuf, bool);

    impl Drop for Silenced {
        fn drop(&mut self) {
            let mut held = HELD
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let list = if self.1 { &mut held.1 } else { &mut held.0 };
            if let Some(at) = list.iter().position(|dead| *dead == self.0) {
                list.remove(at);
            }
            SPOKE.notify_all();
        }
    }
}

/// Where a look at `path` reaches the disk. Waits while a test holds the folder
/// silent; does nothing without the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub fn reach_disk(path: &Path) {
    silent::reach_disk(path);
}

/// Where a look at `path` reaches the disk. Waits while a test holds the folder
/// silent; does nothing without the `test-support` feature.
#[cfg(not(any(test, feature = "test-support")))]
pub fn reach_disk(_path: &Path) {}

/// Where reading what is inside `path` begins. Waits while a test holds the
/// folder slow; does nothing without the `test-support` feature.
#[cfg(any(test, feature = "test-support"))]
pub fn read_folder(path: &Path) {
    silent::read_slowly(path);
}

/// Where reading what is inside `path` begins. Waits while a test holds the
/// folder slow; does nothing without the `test-support` feature.
#[cfg(not(any(test, feature = "test-support")))]
pub fn read_folder(_path: &Path) {}

#[cfg(any(test, feature = "test-support"))]
pub use silent::{Silenced, silence, slow};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_folder_misses_the_deadline_and_answers_once_it_speaks() {
        let root = crate::test_scratch::ScratchDir::new();
        let dead = root.path().join("dead");
        let alive = root.path().join("alive");
        std::fs::create_dir_all(&dead).expect("dead");
        std::fs::create_dir_all(&alive).expect("alive");
        let silenced = silence(&dead);
        let started = Instant::now();
        let mut asked = ask_each(
            vec![dead.clone(), alive.clone()],
            Duration::from_millis(200),
            Path::exists,
        )
        .into_iter();
        assert!(started.elapsed() < Duration::from_secs(5));
        let Some(Asked::Waiting(late)) = asked.next() else {
            panic!("the silent folder answered");
        };
        assert!(matches!(asked.next(), Some(Asked::Answered(true))));
        assert_eq!(late.take(), Late::Waiting);
        drop(silenced);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match late.take() {
                Late::Answered(exists) => {
                    assert!(exists);
                    break;
                }
                Late::Waiting if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => panic!("no late answer: {other:?}"),
            }
        }
    }
}
