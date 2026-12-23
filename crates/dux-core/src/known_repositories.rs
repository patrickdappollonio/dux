//! Which repository each checkout dux deletes in is of, as git last said:
//! asked on threads of their own and kept for the threads that may not ask.
//! What is kept only decides when a surface asks a project delete's question
//! again; the count itself asks git.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What git said of the repository checked out at a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Repository {
    /// The repository with this git common directory.
    At(PathBuf),
    /// None: git named no repository there.
    Nameless,
}

impl Repository {
    /// Its git common directory, when git named one.
    fn common_dir(self) -> Option<PathBuf> {
        match self {
            Self::At(common) => Some(common),
            Self::Nameless => None,
        }
    }
}

/// What git last said of the repository at each checkout, as written.
static LEARNED: Mutex<Option<HashMap<PathBuf, Repository>>> = Mutex::new(None);

/// When [`learn`] last could not learn the repository at each checkout, as
/// written.
static FAILED: Mutex<Option<HashMap<PathBuf, Instant>>> = Mutex::new(None);

/// The questions [`learn`] has under way, one for each checkout.
static LOOKS: crate::folder_wait::Looks<PathBuf, Option<PathBuf>> =
    crate::folder_wait::Looks::new();

fn written(path: &Path) -> PathBuf {
    path.components().collect()
}

/// What dux last learned of the repository checked out at `checkout`, or
/// `None` when it has not. Reads nothing from disk.
pub(crate) fn learned(checkout: &Path) -> Option<Repository> {
    LEARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()?
        .get(&written(checkout))
        .cloned()
}

/// Whether dux has learned that `a` and `b` are checkouts of two different
/// repositories. Reads nothing from disk.
pub(crate) fn known_apart(a: &Path, b: &Path) -> bool {
    matches!(
        (learned(a), learned(b)),
        (Some(Repository::At(a)), Some(Repository::At(b))) if a != b
    )
}

/// Have git asked, on a thread of its own, which repository is checked out at
/// `checkout`, unless dux has learned it, is asking already, or could not
/// learn it within the last [`crate::folder_wait::SILENT_AFTER`]. Never blocks.
pub(crate) fn learn(checkout: &Path) {
    let path = written(checkout);
    let failed_lately = FAILED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|failed| failed.get(&path))
        .is_some_and(|at| at.elapsed() < crate::folder_wait::SILENT_AFTER);
    if failed_lately || learned(checkout).is_some() {
        return;
    }
    let _ = LOOKS.ask(&path.clone(), move || {
        let answer = ask(&path, crate::folder_wait::SILENT_AFTER);
        if learned(&path).is_none() {
            FAILED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(HashMap::new)
                .insert(path, Instant::now());
        }
        answer
    });
}

/// Forget what dux learned of the repository at `checkout`, and that it
/// could not, so the next [`learn`] asks git again.
pub(crate) fn forget(checkout: &Path) {
    let path = written(checkout);
    if let Some(learned) = LEARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        learned.remove(&path);
    }
    if let Some(failed) = FAILED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        failed.remove(&path);
    }
}

/// The git common directory of the repository checked out at `checkout`,
/// asked of git now, waiting at most `limit`, and kept when git answered;
/// `None` when git names none, or it or the folder does not answer in time.
/// Blocking: runs git.
pub(crate) fn ask(checkout: &Path, limit: Duration) -> Option<PathBuf> {
    if limit.is_zero() || crate::folder_wait::silent_folder_holding(checkout).is_some() {
        return None;
    }
    let answer = crate::git::work_tree_identity_within(checkout, limit)
        .ok()?
        .map_or(Repository::Nameless, |(_, common)| Repository::At(common));
    LEARNED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(HashMap::new)
        .insert(written(checkout), answer.clone());
    answer.common_dir()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// Waits until `holds`, failing with `what` after twenty seconds.
    fn wait_until(what: &str, holds: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !holds() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A checkout whose folder did not answer is left alone for a while
    /// after: once it answers again, a question asked meanwhile does not have
    /// git asked about it.
    #[test]
    fn a_checkout_that_could_not_be_learned_is_not_asked_about_again_at_once() {
        let dir = crate::test_scratch::ScratchDir::new();
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        let init = crate::git::test_support::git_command()
            .args(["init", "-q"])
            .current_dir(&checkout)
            .output()
            .unwrap();
        assert!(init.status.success());
        let silenced = crate::folder_wait::silence(&checkout);
        let _look = crate::folder_wait::look(&checkout);
        silenced.pass_the_wait();
        assert!(crate::folder_wait::silent_folder_holding(&checkout).is_some());
        let asked = super::written(&checkout);
        super::learn(&checkout);
        wait_until("the question about the silent folder never ended", || {
            super::LOOKS.under_way(|path| *path == asked).is_empty()
        });
        drop(silenced);
        wait_until("the folder never answered again", || {
            crate::folder_wait::silent_folder_holding(&checkout).is_none()
        });

        super::learn(&checkout);

        // git answers well within this when it is asked.
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(super::learned(&checkout), None, "git was asked again");
    }
}
