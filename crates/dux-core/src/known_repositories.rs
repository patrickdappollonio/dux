//! Which repository each checkout dux deletes in is of, as git said within
//! the last [`crate::folder_wait::SILENT_AFTER`]: asked on threads of their
//! own and kept for the threads that may not ask.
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

/// What dux knows of the repository at each checkout, as written.
#[derive(Default)]
struct Known {
    /// What git last said of each checkout, and when.
    learned: HashMap<PathBuf, (Repository, Instant)>,
    /// When [`learn`] last could not learn the repository at each checkout.
    failed: HashMap<PathBuf, Instant>,
    /// How many times each checkout was forgotten: an answer to a question
    /// asked before the last forget is not kept.
    forgotten: HashMap<PathBuf, u64>,
}

impl Known {
    fn forgotten(&self, path: &Path) -> u64 {
        self.forgotten.get(path).copied().unwrap_or_default()
    }
}

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

fn known<R>(with: impl FnOnce(&mut Known) -> R) -> R {
    with(
        KNOWN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(Known::default),
    )
}

/// The questions [`learn`] has under way, one for each checkout and forget,
/// each answered with what git said.
static LOOKS: crate::folder_wait::Looks<(PathBuf, u64), Option<Repository>> =
    crate::folder_wait::Looks::new();

fn written(path: &Path) -> PathBuf {
    path.components().collect()
}

/// What dux learned of the repository at `checkout` within the last
/// [`crate::folder_wait::SILENT_AFTER`]. Reads nothing from disk.
pub(crate) fn learned(checkout: &Path) -> Option<Repository> {
    known(|known| learned_lately(known, &written(checkout)))
}

/// Whether dux has lately learned that `a` and `b` are checkouts of two
/// different repositories. Reads nothing from disk.
pub(crate) fn known_apart(a: &Path, b: &Path) -> bool {
    matches!(
        (learned(a), learned(b)),
        (Some(Repository::At(a)), Some(Repository::At(b))) if a != b
    )
}

/// Have git asked, off this thread, which repository is at `checkout`, unless
/// dux learned it or failed to within [`crate::folder_wait::SILENT_AFTER`], or is asking.
pub(crate) fn learn(checkout: &Path) {
    let path = written(checkout);
    let Some(forgotten) = known(|known| {
        let failed_lately = known
            .failed
            .get(&path)
            .is_some_and(|at| at.elapsed() < crate::folder_wait::SILENT_AFTER);
        (!failed_lately && learned_lately(known, &path).is_none()).then(|| known.forgotten(&path))
    }) else {
        return;
    };
    #[cfg(test)]
    ASKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(path.clone());
    let _ = LOOKS.ask(&(path.clone(), forgotten), move || {
        let asked = Instant::now();
        let answer = look_up(&path, crate::folder_wait::SILENT_AFTER);
        known(|known| {
            if known.forgotten(&path) != forgotten {
                return;
            }
            match &answer {
                Some(repository) => {
                    known.learned.insert(path, (repository.clone(), asked));
                }
                None => {
                    known.failed.insert(path, Instant::now());
                }
            }
        });
        answer
    });
}

fn learned_lately(known: &Known, path: &Path) -> Option<Repository> {
    known
        .learned
        .get(path)
        .filter(|(_, at)| at.elapsed() < crate::folder_wait::SILENT_AFTER)
        .map(|(repository, _)| repository.clone())
}

/// Forget what dux learned of the repository at `checkout`, or that it could
/// not, and drop the answer of a question about it under way.
pub(crate) fn forget(checkout: &Path) {
    let path = written(checkout);
    known(|known| {
        known.learned.remove(&path);
        known.failed.remove(&path);
        *known.forgotten.entry(path).or_default() += 1;
    });
}

/// The git common directory of the repository checked out at `checkout`,
/// asked of git now, waiting at most `limit`, and kept when git answered;
/// `None` when git names none, or it or the folder does not answer in time.
/// Blocking: runs git.
pub(crate) fn ask(checkout: &Path, limit: Duration) -> Option<PathBuf> {
    let path = written(checkout);
    let forgotten = known(|known| known.forgotten(&path));
    let asked = Instant::now();
    let answer = look_up(checkout, limit)?;
    known(|known| {
        if known.forgotten(&path) == forgotten {
            known.learned.insert(path, (answer.clone(), asked));
        }
    });
    answer.common_dir()
}

/// What git says of the repository at `checkout`, waiting at most `limit`;
/// `None` when it or the folder does not answer in time. Blocking: runs git.
fn look_up(checkout: &Path, limit: Duration) -> Option<Repository> {
    if limit.is_zero() || crate::folder_wait::silent_folder_holding(checkout).is_some() {
        return None;
    }
    Some(
        crate::git::work_tree_identity_within(checkout, limit)
            .ok()?
            .map_or(Repository::Nameless, |(_, common)| Repository::At(common)),
    )
}

/// Every checkout [`learn`] has had git asked about, as written.
#[cfg(test)]
static ASKED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// The checkouts under `root` that [`learn`] has had git asked about.
#[cfg(test)]
pub(crate) fn asked_under(root: &Path) -> std::collections::BTreeSet<PathBuf> {
    let root = written(root);
    ASKED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|path| path.starts_with(&root))
        .cloned()
        .collect()
}

/// Make what dux learned of `checkout` `by` older.
#[cfg(test)]
pub(crate) fn age(checkout: &Path, by: Duration) {
    known(|known| {
        if let Some((_, at)) = known.learned.get_mut(&written(checkout)) {
            *at = at.checked_sub(by).expect("an earlier instant");
        }
    });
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
            super::LOOKS
                .under_way(|(path, _)| *path == asked)
                .is_empty()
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

    /// A repository whose git hangs until the guard drops.
    fn a_repository_where_git_hangs(
        dir: &crate::test_scratch::ScratchDir,
    ) -> (std::path::PathBuf, crate::folder_wait::GitHangs) {
        let checkout = dir.path().join("repo");
        std::fs::create_dir_all(&checkout).unwrap();
        let init = crate::git::test_support::git_command()
            .args(["init", "-q"])
            .current_dir(&checkout)
            .output()
            .unwrap();
        assert!(init.status.success());
        let hangs = crate::folder_wait::GitHangs::at(&checkout);
        (checkout, hangs)
    }

    /// The look at `asked` under way for its `forgotten`th forget.
    fn look_at(
        asked: &std::path::Path,
        forgotten: u64,
    ) -> crate::folder_wait::Look<Option<super::Repository>> {
        let mut looks = super::LOOKS.under_way(|(path, at)| path == asked && *at == forgotten);
        assert_eq!(looks.len(), 1, "no question under way");
        looks.remove(0)
    }

    /// A question about a checkout that was forgotten while git was still
    /// answering it does not put git's answer back.
    #[test]
    fn a_look_under_way_when_its_checkout_is_forgotten_keeps_no_answer() {
        let dir = crate::test_scratch::ScratchDir::new();
        let (checkout, mut hangs) = a_repository_where_git_hangs(&dir);
        let asked = super::written(&checkout);
        super::learn(&checkout);
        hangs.wait_for_git();
        let look = look_at(&asked, 0);

        super::forget(&checkout);
        drop(hangs);
        let answer = look.wait_until(Instant::now() + Duration::from_secs(20));

        assert!(
            matches!(
                answer,
                crate::folder_wait::Late::Answered(Some(super::Repository::At(_)))
            ),
            "git never answered: {answer:?}"
        );
        assert_eq!(super::learned(&checkout), None, "the answer was kept");
    }

    /// A checkout forgotten while a question about it is under way is asked
    /// about afresh by the next learn, rather than joining that question.
    #[test]
    fn a_learn_after_a_forget_asks_git_again() {
        let dir = crate::test_scratch::ScratchDir::new();
        let (checkout, mut hangs) = a_repository_where_git_hangs(&dir);
        let asked = super::written(&checkout);
        super::learn(&checkout);
        hangs.wait_for_git();

        super::forget(&checkout);
        super::learn(&checkout);

        let _ = look_at(&asked, 1);
    }

    /// What git answers is as old as the question: a git slow to answer
    /// leaves an answer that much older.
    #[test]
    fn an_answers_age_counts_from_when_git_was_asked() {
        let dir = crate::test_scratch::ScratchDir::new();
        let (checkout, mut hangs) = a_repository_where_git_hangs(&dir);
        super::learn(&checkout);
        hangs.wait_for_git();
        let git_was_asked_by = Instant::now();
        std::thread::sleep(Duration::from_millis(200));

        drop(hangs);
        wait_until("git never answered", || super::learned(&checkout).is_some());

        let learned_at = super::known(|known| known.learned[&super::written(&checkout)].1);
        assert!(
            learned_at <= git_was_asked_by,
            "the answer is {:?} younger than the question",
            learned_at - git_was_asked_by
        );
    }
}
