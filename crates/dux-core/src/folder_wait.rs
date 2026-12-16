//! Questions about folders that may never answer, such as a folder on a network
//! drive that stopped responding: each is asked on a thread of its own, and the
//! asker waits only until a deadline.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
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
/// come back in the order of `folders`.
pub fn ask_each<T, F>(folders: Vec<PathBuf>, wait: Duration, question: F) -> Vec<Asked<T>>
where
    T: Send + 'static,
    F: Fn(&Path) -> T + Send + Sync + 'static,
{
    let question = std::sync::Arc::new(question);
    let receivers: Vec<Receiver<T>> = folders
        .into_iter()
        .map(|folder| {
            let (tx, rx) = mpsc::channel();
            let question = std::sync::Arc::clone(&question);
            let spawned = std::thread::Builder::new()
                .name("dux-folder-look".to_string())
                .spawn(move || {
                    wait_while_silent(&folder);
                    let _ = tx.send(question(&folder));
                });
            if let Err(err) = spawned {
                crate::logger::error(&format!(
                    "could not start a look at a folder, so dux treats it as not answering: {err}"
                ));
            }
            rx
        })
        .collect();
    let deadline = Instant::now() + wait;
    receivers
        .into_iter()
        .map(|rx| {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(answer) => Asked::Answered(answer),
                Err(_) => Asked::Waiting(LateAnswer(rx)),
            }
        })
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
mod silent {
    use std::path::{Path, PathBuf};
    use std::sync::{Condvar, Mutex};

    static SILENT: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static SPOKE: Condvar = Condvar::new();

    pub(super) fn wait_while_silent(folder: &Path) {
        let mut silent = SILENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while silent.iter().any(|dead| folder.starts_with(dead)) {
            silent = SPOKE
                .wait(silent)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// Stands in for a drive that stopped answering at `folder`: every question
    /// [`super::ask_each`] asks about it or anything inside it waits until the
    /// guard drops. Compiled only for tests and the `test-support` feature.
    #[must_use]
    pub fn silence(folder: &Path) -> Silenced {
        SILENT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(folder.to_path_buf());
        Silenced(folder.to_path_buf())
    }

    /// A folder made silent by [`silence`]; it answers again when this drops.
    #[derive(Debug)]
    pub struct Silenced(PathBuf);

    impl Drop for Silenced {
        fn drop(&mut self) {
            let mut silent = SILENT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = silent.iter().position(|dead| *dead == self.0) {
                silent.remove(at);
            }
            SPOKE.notify_all();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
use silent::wait_while_silent;
#[cfg(any(test, feature = "test-support"))]
pub use silent::{Silenced, silence};

#[cfg(not(any(test, feature = "test-support")))]
fn wait_while_silent(_folder: &Path) {}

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
