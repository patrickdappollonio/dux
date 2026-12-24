//! Per-worktree FIFO lane serializing git writes against git's `index.lock`,
//! and ordering changed-files reads after the writes asked for before them.
//! The reads themselves take no index lock.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::model::ChangedFile;

#[derive(Debug, Default)]
struct LaneState {
    next: u64,
    serving: u64,
    skipped: BTreeSet<u64>,
}

#[derive(Debug, Default)]
struct Lane {
    state: Mutex<LaneState>,
    turn: Condvar,
}

impl Lane {
    fn advance(&self, state: &mut LaneState) {
        state.serving += 1;
        while state.skipped.remove(&state.serving) {
            state.serving += 1;
        }
        self.turn.notify_all();
    }
}

fn lanes() -> &'static Mutex<HashMap<PathBuf, Arc<Lane>>> {
    static LANES: OnceLock<Mutex<HashMap<PathBuf, Arc<Lane>>>> = OnceLock::new();
    LANES.get_or_init(|| Mutex::new(HashMap::new()))
}

// Holds the map lock while locking `lane.state` so `record_worktree` cannot
// rekey mid-enqueue; performs no filesystem I/O (called from UI/engine threads).
fn take_place<T>(worktree: &Path, take: impl FnOnce(&Arc<Lane>, &mut LaneState) -> T) -> T {
    let mut lanes = lanes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let lane = lanes.entry(worktree.to_path_buf()).or_default();
    let mut state = lane
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    take(lane, &mut state)
}

impl Lane {
    fn is_idle(&self) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.serving == state.next
    }
}

/// Aliases `worktree` to the lane of `resolved`, the real folder a look found
/// it leads to, when idle so symlinks share one queue.
pub fn record_worktree(worktree: &Path, resolved: PathBuf) {
    if resolved == worktree {
        return;
    }
    let mut lanes = lanes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let given = lanes.get(worktree).cloned();
    let canonical = lanes.get(&resolved).cloned();
    match (given, canonical) {
        (Some(given), Some(canonical)) => {
            if !Arc::ptr_eq(&given, &canonical) && given.is_idle() {
                lanes.insert(worktree.to_path_buf(), canonical);
            }
        }
        (Some(given), None) => {
            lanes.insert(resolved, given);
        }
        (None, Some(canonical)) => {
            lanes.insert(worktree.to_path_buf(), canonical);
        }
        (None, None) => {
            let lane = Arc::new(Lane::default());
            lanes.insert(worktree.to_path_buf(), Arc::clone(&lane));
            lanes.insert(resolved, lane);
        }
    }
}

/// `worktree`'s turn now, when nobody holds it or waits for it; `None`
/// otherwise. Never queues, so nothing ever waits behind it.
pub fn try_turn(worktree: &Path) -> Option<Turn> {
    take_place(worktree, |lane, state| {
        if state.serving != state.next {
            return None;
        }
        state.next += 1;
        Some(Turn {
            lane: Arc::clone(lane),
        })
    })
}

/// One listing's rows: (staged, unstaged).
pub type ChangedFiles = (Vec<ChangedFile>, Vec<ChangedFile>);

/// Maximum wait for a lane turn in [`request_changed_files`], kept below the
/// web per-read timeout so long git hooks do not stall the Changes pane.
pub const REQUEST_TURN_WAIT: Duration = Duration::from_secs(5);

/// Polls `worktree`'s changed files if the lane is idle, else returns `None`.
/// Call on a worker thread.
pub fn poll_changed_files(worktree: &Path) -> Option<anyhow::Result<ChangedFiles>> {
    let _turn = try_turn(worktree)?;
    Some(crate::git::changed_files_for_display(worktree))
}

/// Reads `worktree`'s changed files on a worker thread, waiting up to
/// [`REQUEST_TURN_WAIT`] for a turn before reading without one.
///
/// # Errors
///
/// Fails when git fails to list changed files.
pub fn request_changed_files(worktree: &Path) -> anyhow::Result<ChangedFiles> {
    request_changed_files_within(worktree, REQUEST_TURN_WAIT)
}

/// [`request_changed_files`], waiting `wait` for the turn.
///
/// # Errors
///
/// Fails when the listing does.
pub fn request_changed_files_within(
    worktree: &Path,
    wait: Duration,
) -> anyhow::Result<ChangedFiles> {
    if let Some(_turn) = ticket(worktree).wait_at_most(wait) {
        return crate::git::changed_files_for_display(worktree);
    }
    crate::logger::info(&format!(
        "the changed files of {} were read while a change to it still held its turn after {}s",
        worktree.display(),
        crate::duration_text::whole_seconds(wait)
    ));
    crate::git::changed_files_for_display(worktree)
}

/// A place in `worktree`'s lane, taken in the order changes are asked for.
#[derive(Debug)]
pub struct Ticket {
    lane: Arc<Lane>,
    number: u64,
    used: bool,
}

/// Enqueues a place in `worktree`'s lane without filesystem I/O; safe to call
/// on the engine or UI thread before handing the ticket to a worker.
pub fn ticket(worktree: &Path) -> Ticket {
    take_place(worktree, |lane, state| {
        let number = state.next;
        state.next += 1;
        Ticket {
            lane: Arc::clone(lane),
            number,
            used: false,
        }
    })
}

/// The turn a ticket waited for; the next change's turn starts when it drops.
#[derive(Debug)]
pub struct Turn {
    lane: Arc<Lane>,
}

impl Ticket {
    /// Wait, on the worker, until every change asked for earlier has finished.
    pub fn wait(mut self) -> Turn {
        self.used = true;
        let mut state = self
            .lane
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.serving != self.number {
            state = self
                .lane
                .turn
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        drop(state);
        Turn {
            lane: Arc::clone(&self.lane),
        }
    }
}

impl Ticket {
    /// [`Self::wait`], giving up after `bound`: `None` when the turn did not
    /// come in time, in which case this ticket's turn is given up.
    pub fn wait_at_most(mut self, bound: std::time::Duration) -> Option<Turn> {
        let deadline = std::time::Instant::now() + bound;
        let mut state = self
            .lane
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.serving != self.number {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self
                .lane
                .turn
                .wait_timeout(state, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        drop(state);
        self.used = true;
        Some(Turn {
            lane: Arc::clone(&self.lane),
        })
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.used {
            return;
        }
        let mut state = self
            .lane
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.serving == self.number {
            self.lane.advance(&mut state);
        } else {
            state.skipped.insert(self.number);
        }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut state = self
            .lane
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.lane.advance(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_later_change_waits_for_the_earlier_one() {
        let dir = tempfile::tempdir().unwrap();
        let first = ticket(dir.path());
        let second = ticket(dir.path());
        let (release, gate) = mpsc::channel::<()>();
        let (order_tx, order) = mpsc::channel::<&str>();
        let order_second = order_tx.clone();
        let later = std::thread::spawn(move || {
            let _turn = second.wait();
            order_second.send("second").unwrap();
        });
        let earlier = std::thread::spawn(move || {
            let _turn = first.wait();
            gate.recv().unwrap();
            order_tx.send("first").unwrap();
        });
        assert!(
            order.recv_timeout(Duration::from_millis(200)).is_err(),
            "the later change ran while the earlier one held its turn"
        );
        release.send(()).unwrap();
        assert_eq!(order.recv().unwrap(), "first");
        assert_eq!(order.recv().unwrap(), "second");
        earlier.join().unwrap();
        later.join().unwrap();
    }

    #[test]
    fn a_ticket_given_up_passes_its_turn_on() {
        let dir = tempfile::tempdir().unwrap();
        let first = ticket(dir.path());
        let abandoned = ticket(dir.path());
        let third = ticket(dir.path());
        drop(abandoned);
        drop(first.wait());
        let (done_tx, done) = mpsc::channel();
        std::thread::spawn(move || {
            let _turn = third.wait();
            done_tx.send(()).unwrap();
        });
        done.recv_timeout(Duration::from_secs(5))
            .expect("the turn reached the third ticket");
    }

    fn repo_with_a_change() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = crate::git::test_support::git_command()
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "user.email", "t@t"]);
        std::fs::write(dir.path().join("f.txt"), "one\n").unwrap();
        std::fs::write(dir.path().join("same.txt"), "same\n").unwrap();
        git(&["add", "f.txt", "same.txt"]);
        git(&["commit", "-q", "-m", "init"]);
        std::fs::write(dir.path().join("f.txt"), "two\n").unwrap();
        dir
    }

    #[test]
    fn a_poll_skips_a_busy_lane_and_queues_nothing() {
        let repo = repo_with_a_change();
        let running = ticket(repo.path()).wait();

        assert!(poll_changed_files(repo.path()).is_none());

        let next = ticket(repo.path());
        drop(running);
        assert!(next.wait_at_most(Duration::ZERO).is_some());
        let (_, unstaged) = poll_changed_files(repo.path())
            .expect("an idle lane is read")
            .unwrap();
        assert_eq!(unstaged.len(), 1);
    }

    #[test]
    fn a_request_past_its_wait_reads_and_gives_its_place_up() {
        let repo = repo_with_a_change();
        let running = ticket(repo.path()).wait();

        let (_, unstaged) =
            request_changed_files_within(repo.path(), Duration::from_millis(50)).unwrap();
        assert_eq!(unstaged[0].path, "f.txt");

        drop(running);
        assert!(
            try_turn(repo.path()).is_some(),
            "the request left a place nobody will take"
        );
    }

    /// A person's own commit in the worktree is never refused because dux is
    /// reading its changes at that moment.
    #[test]
    fn a_commit_is_not_refused_while_the_changes_are_read() {
        let repo = repo_with_a_change();
        let worktree = repo.path().to_path_buf();
        let refused = crate::git::test_support::commits_refused_while_reading(
            repo.path(),
            "same.txt",
            200,
            move || {
                request_changed_files(&worktree).unwrap();
                poll_changed_files(&worktree)
                    .expect("nothing else holds the lane")
                    .unwrap();
            },
        );
        assert_eq!(refused, 0, "commits refused for the index lock");
    }

    #[test]
    fn a_symlinked_spelling_shares_the_recorded_lane() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        record_worktree(&link, real.canonicalize().unwrap());

        let running = ticket(&real.canonicalize().unwrap()).wait();
        assert!(try_turn(&link).is_none(), "the link has a lane of its own");
        drop(running);
        assert!(try_turn(&link).is_some());
    }

    #[test]
    fn a_stopped_listing_holds_its_turn_until_its_git_has_exited() {
        let repo = repo_with_a_change();
        let hook = repo.path().join(".git/fsmonitor-hang");
        let pid_file = repo.path().join(".git/git-pid");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\ntrap '' TERM\necho $PPID > {}\nsleep 30\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let out = crate::git::test_support::git_command()
            .args(["config", "core.fsmonitor", hook.to_str().unwrap()])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(out.status.success());

        let worktree = repo.path().to_path_buf();
        let reader = std::thread::spawn(move || {
            crate::git::listing_child::with_limits(
                Duration::from_millis(300),
                Duration::from_millis(300),
                || request_changed_files(&worktree),
            )
        });
        while !pid_file.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let next = ticket(repo.path());
        let _turn = next.wait();

        let git: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let git = rustix::process::Pid::from_raw(git).unwrap();
        assert!(
            rustix::process::test_kill_process(git).is_err(),
            "the turn came back while the listing's git still ran"
        );
        assert!(reader.join().unwrap().is_err());
    }
}
