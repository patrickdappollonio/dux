//! Which repository each checkout dux deletes in is of, as git last said:
//! asked on threads of their own and kept for the threads that may not ask.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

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
/// `checkout`, unless dux has learned it or is asking already. Never blocks.
pub(crate) fn learn(checkout: &Path) {
    if learned(checkout).is_some() {
        return;
    }
    let path = written(checkout);
    let _ = LOOKS.ask(&path.clone(), move || {
        ask(&path, crate::folder_wait::SILENT_AFTER)
    });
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
