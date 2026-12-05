//! One test process's run: its id, the heartbeat that says it is alive, and the
//! cleanup of what it (or a dead earlier run) left in Docker.
//!
//! A run touches only what carries its own id, and the heartbeat lock decides
//! which earlier runs are dead. CONTRIBUTING has the rest for a person.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

/// The label naming the run that created a container or network.
pub const RUN_LABEL: &str = "dux-journeys.run";

/// This user's cache directory for the suite (`~/.cache/dux-journeys`),
/// independent of `TMPDIR`.
///
/// # Panics
///
/// When neither `XDG_CACHE_HOME` nor `HOME` is set.
pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .expect("neither XDG_CACHE_HOME nor HOME is set; the journeys need a cache directory");
    base.join("dux-journeys")
}

fn runs_dir() -> PathBuf {
    cache_dir().join("runs")
}

struct Run {
    id: String,
    // Held, never read: the open, locked file is the heartbeat.
    _heartbeat: File,
}

static RUN: OnceLock<Run> = OnceLock::new();

/// This process's run id, starting the run (heartbeat and signal cleanup) the
/// first time it is asked for.
///
/// # Panics
///
/// The first time, when the run's heartbeat file cannot be created or locked.
pub fn run_id() -> &'static str {
    &RUN.get_or_init(|| {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let dir = runs_dir();
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|err| panic!("create the run directory {}: {err}", dir.display()));
        // The heartbeat is locked under a name no sweep reads and only then
        // renamed, so another run's sweep never finds it free.
        let path = dir.join(format!("{id}.lock"));
        let unplaced = dir.join(format!("{id}.lock.new"));
        let heartbeat = File::create(&unplaced)
            .unwrap_or_else(|err| panic!("create the run heartbeat {}: {err}", unplaced.display()));
        heartbeat
            .lock()
            .unwrap_or_else(|err| panic!("lock the run heartbeat {}: {err}", unplaced.display()));
        std::fs::rename(&unplaced, &path)
            .unwrap_or_else(|err| panic!("place the run heartbeat {}: {err}", path.display()));
        install_signal_cleanup(id.clone());
        Run {
            id,
            _heartbeat: heartbeat,
        }
    })
    .id
}

/// What a run's heartbeat says about it.
#[derive(Debug, PartialEq, Eq)]
pub enum Liveness {
    /// Its lock is held: the run's process is alive.
    Alive,
    /// Its lock file exists and is free: the run is over.
    Dead,
    /// No lock file this user can see: not ours to judge.
    Unknown,
}

/// Read the heartbeat at `path`.
pub fn liveness(path: &Path) -> Liveness {
    let Ok(file) = OpenOptions::new().read(true).open(path) else {
        return Liveness::Unknown;
    };
    match file.try_lock() {
        Ok(()) => Liveness::Dead,
        Err(TryLockError::WouldBlock) => Liveness::Alive,
        Err(TryLockError::Error(_)) => Liveness::Unknown,
    }
}

fn docker(args: &[&str]) -> std::process::Output {
    Command::new("docker")
        .args(args)
        .output()
        .expect("run docker (is Docker installed and running?)")
}

fn listed(args: &[&str]) -> Vec<String> {
    String::from_utf8_lossy(&docker(args).stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Remove every container, then every network, labelled with `run`. Errors are
/// ignored on purpose: a container may already be gone, which is the goal.
pub fn remove_run(run: &str) {
    let filter = format!("label={RUN_LABEL}={run}");
    for id in listed(&["ps", "-aq", "--filter", &filter]) {
        let _ = docker(&["rm", "-f", "-v", &id]);
    }
    for id in listed(&["network", "ls", "-q", "--filter", &filter]) {
        let _ = docker(&["network", "rm", &id]);
    }
}

/// Remove what dead runs left: every heartbeat file here whose run is dead has
/// that run's containers and networks removed, then the file itself. Live runs,
/// and runs with no heartbeat here, are left alone.
pub fn sweep_dead_runs() {
    remove_unplaced_heartbeats(&runs_dir(), UNPLACED_GRACE);
    let Ok(entries) = std::fs::read_dir(runs_dir()) else {
        return;
    };
    let me = run_id();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(run) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".lock"))
            .map(str::to_string)
        else {
            continue;
        };
        if run == me || !run.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        if liveness(&path) == Liveness::Dead {
            remove_run(&run);
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// How long an unplaced heartbeat may sit unlocked before a sweep calls it a
/// crash's leftover: far longer than locking and renaming it takes.
const UNPLACED_GRACE: Duration = Duration::from_secs(60);

/// Remove every `<id>.lock.new` in `dir` that is not locked and is older than
/// `grace`: a run that crashed between creating its heartbeat and placing it.
fn remove_unplaced_heartbeats(dir: &Path, grace: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let unplaced = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".lock.new"))
            .is_some_and(|run| !run.is_empty() && run.chars().all(|c| c.is_ascii_hexdigit()));
        if !unplaced || liveness(&path) != Liveness::Dead {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > grace);
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// On SIGINT, SIGTERM or SIGQUIT: remove this run's containers and networks,
/// then let the signal do what it would have done. A second SIGINT while that
/// removal is still running ends the process at once and leaves the rest to the
/// next run's sweep.
fn install_signal_cleanup(run: String) {
    use signal_hook::consts::{SIGINT, SIGQUIT, SIGTERM};
    let mut signals = match signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGQUIT]) {
        Ok(signals) => signals,
        Err(err) => {
            crate::util::say(&format!(
                "dux-journeys: cannot watch for Ctrl-C ({err}); the next run cleans up instead"
            ));
            return;
        }
    };
    std::thread::spawn(move || {
        let mut received = signals.forever();
        let Some(signal) = received.next() else {
            return;
        };
        crate::util::say(
            "dux-journeys: interrupted; removing this run's containers and networks \
             (Ctrl-C again to stop without waiting)",
        );
        std::thread::spawn(move || {
            remove_run(&run);
            let _ = std::fs::remove_file(runs_dir().join(format!("{run}.lock")));
            let _ = signal_hook::low_level::emulate_default_handler(signal);
            std::process::exit(130);
        });
        if received.any(|again| again == SIGINT) {
            crate::util::say(
                "dux-journeys: Ctrl-C again; stopping now, and the next run removes what this \
                 one left",
            );
            let _ = signal_hook::low_level::emulate_default_handler(SIGINT);
            std::process::exit(130);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dux-journeys-liveness-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("run.lock")
    }

    #[test]
    fn a_held_heartbeat_is_alive_and_a_released_one_is_dead() {
        let path = scratch("held");
        let held = File::create(&path).unwrap();
        held.lock().unwrap();
        assert_eq!(liveness(&path), Liveness::Alive);
        drop(held);
        assert_eq!(liveness(&path), Liveness::Dead);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn only_an_old_unlocked_unplaced_heartbeat_is_swept() {
        let dir = scratch("unplaced").parent().unwrap().to_path_buf();
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(3600);
        let make = |name: &str, aged: bool| {
            let path = dir.join(name);
            let file = File::create(&path).unwrap();
            if aged {
                file.set_modified(long_ago).unwrap();
            }
            (path, file)
        };
        let (crashed, _) = make("aa11.lock.new", true);
        let (fresh, _) = make("bb22.lock.new", false);
        let (held, held_file) = make("cc33.lock.new", true);
        held_file.lock().unwrap();
        let (placed, _) = make("dd44.lock", true);
        remove_unplaced_heartbeats(&dir, Duration::from_secs(60));
        assert!(!crashed.exists(), "a crash's leftover is removed");
        assert!(
            fresh.exists(),
            "a run still placing its heartbeat is left alone"
        );
        assert!(held.exists(), "a locked heartbeat is left alone");
        assert!(
            placed.exists(),
            "a placed heartbeat is the run sweep's to judge"
        );
        drop(held_file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_heartbeat_is_nobody_this_run_may_judge() {
        let path = scratch("missing");
        assert_eq!(liveness(&path), Liveness::Unknown);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
