//! One bounded subprocess runner: spawn, drain both pipes on their own threads,
//! wait with a hard wall-clock cap, and kill and reap anything still running.
//!
//! For third-party CLIs whose output dux reads and which must not be able to
//! park a worker thread forever. Unlike `git::wait_child_or_kill`, it drains
//! stdout, so it fits where the output is the answer.

use std::collections::BTreeSet;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

/// Leader pids of the process groups of the running bounded children. A child in
/// its own group gets no Ctrl-C or hangup, so [`kill_live_child_groups`] ends them.
static LIVE_CHILD_GROUPS: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

/// Kill every process group a bounded call is running, so a wedged child and
/// what it started do not outlive dux.
///
/// Safe in a panic hook: it never blocks on the registry (a call holding it is
/// skipped) and allocates nothing.
pub fn kill_live_child_groups() {
    kill_groups_in(&LIVE_CHILD_GROUPS);
}

/// [`kill_live_child_groups`] over `registry`.
fn kill_groups_in(registry: &Mutex<BTreeSet<i32>>) {
    let groups = match registry.try_lock() {
        Ok(groups) => groups,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => return,
    };
    for &leader in groups.iter() {
        if let Some(pid) = rustix::process::Pid::from_raw(leader) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}

/// A child's group in [`LIVE_CHILD_GROUPS`]; dropped right after the leader is
/// reaped, so a reused pid is never killed in its place.
struct LiveChildGroup(Option<i32>);

impl LiveChildGroup {
    /// Register `child`'s group when it leads one of its own; a child sharing
    /// dux's group is skipped, so dux never kills its own group.
    fn register(child: &std::process::Child) -> Self {
        let leader = child.id().cast_signed();
        let leads_its_group = rustix::process::Pid::from_raw(leader)
            .is_some_and(|pid| rustix::process::getpgid(Some(pid)).is_ok_and(|group| group == pid));
        if !leads_its_group {
            return Self(None);
        }
        LIVE_CHILD_GROUPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(leader);
        Self(Some(leader))
    }
}

impl Drop for LiveChildGroup {
    fn drop(&mut self) {
        if let Some(leader) = self.0.take() {
            LIVE_CHILD_GROUPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&leader);
        }
    }
}

/// How the child comes to lead a process group of its own. The cap kills the
/// whole group, so a grandchild cannot outlive it holding the pipes open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildGroup {
    /// The runner starts the child in a new process group of its own.
    New,
    /// The command calls `setsid` in a `pre_exec` hook. A group leader cannot
    /// start a session, so the runner must not also give it a group.
    SessionSetByCaller,
}

/// Floor on how long to wait for the reader threads once the child is gone: a
/// short fixed window loses the scheduling race on a loaded machine and returns
/// empty output. See [`run_command_with_timeout`].
pub(crate) const DEFAULT_READER_DRAIN: Duration = Duration::from_secs(2);

/// Outcome of a bounded invocation. `Failed` carries the failure text so callers
/// can log the real cause rather than conflating it with a timeout.
#[derive(Debug)]
pub(crate) enum CommandOutcome {
    /// The child exited on its own; the output is whatever was drained.
    Completed(Output),
    /// The wall-clock cap elapsed first. The child has been killed and reaped.
    TimedOut,
    /// The child could not be spawned for a reason other than its program being
    /// absent, or waiting on it failed.
    Failed(String),
    /// The program is not there: spawning it failed with "not found". The one
    /// launch error that says something about what is installed.
    NotFound(String),
}

/// Run `cmd` with stdout and stderr drained on threads and a hard wall-clock
/// cap, killing and reaping the child unless it completes. Returns within
/// roughly `timeout + reader_drain` however wedged a pipe is. `group`: see
/// [`ChildGroup`]; `label` names the program in failure text.
pub(crate) fn run_command_with_timeout(
    mut cmd: Command,
    group: ChildGroup,
    timeout: Duration,
    reader_drain: Duration,
    label: &str,
) -> CommandOutcome {
    run_with_timeout(&mut cmd, group, timeout, reader_drain, label)
}

/// [`run_command_with_timeout`], for a command the caller keeps.
pub(crate) fn run_with_timeout(
    cmd: &mut Command,
    group: ChildGroup,
    timeout: Duration,
    reader_drain: Duration,
    label: &str,
) -> CommandOutcome {
    match group {
        ChildGroup::New => {
            cmd.process_group(0);
        }
        ChildGroup::SessionSetByCaller => {}
    }
    let mut child = match cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return CommandOutcome::NotFound(err.to_string());
        }
        Err(err) => return CommandOutcome::Failed(err.to_string()),
    };
    let live = LiveChildGroup::register(&child);

    // Readers run on their own threads so a full pipe cannot wedge the child; the
    // channel lets us wait with a deadline and abandon them.
    let (tx, rx) = std::sync::mpsc::channel();
    if let (Some(out), Some(err)) = (child.stdout.take(), child.stderr.take()) {
        read_on_a_thread(out, Pipe::Out, tx.clone());
        read_on_a_thread(err, Pipe::Err, tx);
    } else {
        // Unreachable with piped stdio, but the spawned child must not leak.
        kill_with_group(&mut child);
        let _ = child.wait();
        drop(live);
        return CommandOutcome::Failed(format!("{label} stdout/stderr pipe unavailable"));
    }

    let start = Instant::now();
    let deadline = start + timeout;
    let mut pipes = Pipes::default();
    // A child closes its pipes as it exits, so waiting for both to close ends
    // the moment it is gone; one that closed them early and runs on is looked
    // at again below.
    pipes.read_until(&rx, deadline);
    let mut pause = FIRST_PAUSE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                drop(live);
                // What is left of the cap, never less than the floor.
                let (stdout, stderr) =
                    pipes.finish(&rx, deadline.max(Instant::now() + reader_drain));
                return CommandOutcome::Completed(Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) => {
                if start.elapsed() >= timeout {
                    kill_with_group(&mut child);
                    let _ = child.wait();
                    drop(live);
                    // Best-effort drain; the readers unblock once the killed
                    // child's pipes close.
                    let _ = pipes.finish(&rx, Instant::now() + reader_drain);
                    return CommandOutcome::TimedOut;
                }
                std::thread::sleep(pause.min(deadline.saturating_duration_since(Instant::now())));
                pause = (pause * 2).min(POLL_INTERVAL);
            }
            Err(err) => {
                kill_with_group(&mut child);
                let _ = child.wait();
                drop(live);
                let _ = pipes.finish(&rx, Instant::now() + reader_drain);
                return CommandOutcome::Failed(format!("waiting for {label} failed: {err}"));
            }
        }
    }
}

/// Which of the child's pipes a reader drained.
#[derive(Clone, Copy)]
enum Pipe {
    Out,
    Err,
}

/// Read all of `pipe` on a thread of its own and send it on `tx` as `which`.
fn read_on_a_thread(
    mut pipe: impl std::io::Read + Send + 'static,
    which: Pipe,
    tx: std::sync::mpsc::Sender<(Pipe, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.read_to_end(&mut buf);
        let _ = tx.send((which, buf));
    });
}

/// What the readers of the child's two pipes have sent so far.
#[derive(Default)]
struct Pipes {
    out: Option<Vec<u8>>,
    err: Option<Vec<u8>>,
}

impl Pipes {
    /// Take what the readers send until both have, or `until` passes.
    fn read_until(&mut self, rx: &std::sync::mpsc::Receiver<(Pipe, Vec<u8>)>, until: Instant) {
        while self.out.is_none() || self.err.is_none() {
            let Ok((which, buf)) = rx.recv_timeout(until.saturating_duration_since(Instant::now()))
            else {
                return;
            };
            match which {
                Pipe::Out => self.out = Some(buf),
                Pipe::Err => self.err = Some(buf),
            }
        }
    }

    /// Both pipes' output, waiting for the readers until `until` at most; a
    /// pipe still held open by then counts as empty.
    fn finish(
        mut self,
        rx: &std::sync::mpsc::Receiver<(Pipe, Vec<u8>)>,
        until: Instant,
    ) -> (Vec<u8>, Vec<u8>) {
        self.read_until(rx, until);
        (self.out.unwrap_or_default(), self.err.unwrap_or_default())
    }
}

/// Kill `child` and, when it leads a group of its own, the whole group. A child
/// sharing dux's group is never group-killed.
fn kill_with_group(child: &mut std::process::Child) {
    if let Some(pid) = rustix::process::Pid::from_raw(child.id().cast_signed())
        && rustix::process::getpgid(Some(pid)).is_ok_and(|group| group == pid)
    {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
}

/// The first pause between two looks at a child that closed its pipes and
/// has not exited yet; each pause doubles, up to [`POLL_INTERVAL`].
const FIRST_PAUSE: Duration = Duration::from_millis(1);

/// The longest pause between two looks at a child that closed its pipes and
/// runs on: long enough that a long timeout costs few wakeups.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[cfg(test)]
mod tests {
    use super::*;

    /// A bounded call's group is in the registry while the call runs and
    /// gone once it returns.
    #[test]
    fn a_running_call_registers_its_group_until_it_returns() {
        let dir = crate::test_scratch::ScratchDir::new();
        let pid_file = dir.path().join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("echo $$ > \"$1\"; exec sleep 30")
            .arg("sh")
            .arg(&pid_file);
        let call = std::thread::spawn(move || {
            run_command_with_timeout(
                cmd,
                ChildGroup::New,
                Duration::from_secs(3),
                DEFAULT_READER_DRAIN,
                "sh",
            )
        });
        let deadline = Instant::now() + Duration::from_secs(3);
        let leader = loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                break pid;
            }
            assert!(Instant::now() < deadline, "the child never started");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            LIVE_CHILD_GROUPS.lock().unwrap().contains(&leader),
            "a running call's group is registered"
        );

        let outcome = call.join().unwrap();

        assert!(matches!(outcome, CommandOutcome::TimedOut), "{outcome:?}");
        assert!(
            !LIVE_CHILD_GROUPS.lock().unwrap().contains(&leader),
            "a call that returned leaves nothing to kill"
        );
    }

    /// The shutdown helper kills a registered group. Run over a registry of
    /// the test's own, so it cannot reach a call another test has running;
    /// nothing signals the leader by its pid, so its death is the group kill.
    #[test]
    fn the_shutdown_helper_kills_a_registered_group() {
        let mut leader = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let registry = Mutex::new(BTreeSet::from([leader.id().cast_signed()]));

        kill_groups_in(&registry);

        let status = leader.wait().unwrap();
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(9)
        );
    }

    #[test]
    fn only_a_program_that_is_not_there_is_told_apart_as_not_found() {
        let missing = Command::new("/nonexistent/dux/no-such-program");
        assert!(matches!(
            run_command_with_timeout(
                missing,
                ChildGroup::New,
                Duration::from_secs(5),
                DEFAULT_READER_DRAIN,
                "t"
            ),
            CommandOutcome::NotFound(_)
        ));
        // A file that is there but cannot be executed is a failure, not absent.
        let dir = crate::test_scratch::ScratchDir::new();
        let plain = dir.path().join("not-executable");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        let outcome = run_command_with_timeout(
            Command::new(&plain),
            ChildGroup::New,
            Duration::from_secs(5),
            DEFAULT_READER_DRAIN,
            "t",
        );
        assert!(matches!(outcome, CommandOutcome::Failed(_)), "{outcome:?}");
    }

    #[test]
    fn a_completed_command_returns_its_output() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf hello; printf oops >&2"]);
        match run_command_with_timeout(
            cmd,
            ChildGroup::New,
            Duration::from_secs(5),
            DEFAULT_READER_DRAIN,
            "sh",
        ) {
            CommandOutcome::Completed(output) => {
                assert!(output.status.success());
                assert_eq!(String::from_utf8_lossy(&output.stdout), "hello");
                assert_eq!(String::from_utf8_lossy(&output.stderr), "oops");
            }
            other => panic!("expected a completed run, got {other:?}"),
        }
    }

    /// A command returns as it exits. The child sleeps three quarters of
    /// [`POLL_INTERVAL`]. Certain: a call that returns as the child exits
    /// takes about that long, and one that sleeps the whole interval once it
    /// finds the child running takes at least the interval. Likely: such a
    /// call's first look, right after the spawn, finds the child running,
    /// unless its thread is paused for tens of milliseconds there. A loaded
    /// machine gets several runs to come in under the interval.
    #[test]
    fn a_quick_command_returns_the_moment_it_exits() {
        let child_sleeps = POLL_INTERVAL * 3 / 4;
        let mut quickest = Duration::MAX;
        for _ in 0..20 {
            let mut sleeps = Command::new("sleep");
            sleeps.arg(format!("{}", child_sleeps.as_secs_f64()));
            let start = Instant::now();
            let outcome = run_command_with_timeout(
                sleeps,
                ChildGroup::New,
                Duration::from_secs(5),
                DEFAULT_READER_DRAIN,
                "sleep",
            );
            let took = start.elapsed();
            assert!(
                matches!(&outcome, CommandOutcome::Completed(output) if output.status.success()),
                "{outcome:?}"
            );
            assert!(
                took >= child_sleeps,
                "the child ran {took:?}, less than it sleeps"
            );
            quickest = quickest.min(took);
            if quickest < POLL_INTERVAL {
                break;
            }
        }
        assert!(
            quickest < POLL_INTERVAL,
            "the quickest of the runs took {quickest:?}"
        );
    }

    #[test]
    fn a_command_that_outlives_the_cap_times_out_and_is_reaped() {
        // A real sleeping child, killed by the cap. Deliberately a genuine
        // subprocess rather than a mock: the contract being pinned is that the
        // caller returns promptly, which is a property of the kill, not of the
        // bookkeeping.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"]);
        let start = Instant::now();
        let outcome = run_command_with_timeout(
            cmd,
            ChildGroup::New,
            Duration::from_millis(200),
            DEFAULT_READER_DRAIN,
            "sh",
        );
        assert!(
            matches!(outcome, CommandOutcome::TimedOut),
            "expected a timeout, got {outcome:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the cap must return promptly, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_command_in_a_session_of_its_own_takes_its_whole_group_down_on_the_cap() {
        use std::os::unix::process::CommandExt as _;
        let dir = crate::test_scratch::ScratchDir::new();
        let pid_file = dir.path().join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "sleep 60 & echo $! > '{}'; wait",
            pid_file.display()
        ));
        // SAFETY: `setsid` is async-signal-safe and touches no Rust state.
        unsafe {
            cmd.pre_exec(|| {
                rustix::process::setsid().map_err(std::io::Error::from)?;
                Ok(())
            });
        }
        let outcome = run_command_with_timeout(
            cmd,
            ChildGroup::SessionSetByCaller,
            Duration::from_millis(500),
            DEFAULT_READER_DRAIN,
            "sh",
        );
        assert!(matches!(outcome, CommandOutcome::TimedOut), "{outcome:?}");
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("the grandchild started")
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::file_drop::process_can_answer(pid) {
            assert!(
                Instant::now() < deadline,
                "the grandchild outlived the command's group"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_plain_command_takes_its_whole_group_down_on_the_cap() {
        // The grandchild keeps stderr open, so if it survived the kill the call
        // would also overrun its cap by the drain floor.
        let dir = crate::test_scratch::ScratchDir::new();
        let pid_file = dir.path().join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "sleep 60 & echo $! > '{}'; wait",
            pid_file.display()
        ));
        let start = Instant::now();
        let outcome = run_command_with_timeout(
            cmd,
            ChildGroup::New,
            Duration::from_millis(500),
            DEFAULT_READER_DRAIN,
            "sh",
        );
        let took = start.elapsed();
        assert!(matches!(outcome, CommandOutcome::TimedOut), "{outcome:?}");
        assert!(
            took < Duration::from_millis(500) + DEFAULT_READER_DRAIN,
            "nothing may hold the pipe past the cap, took {took:?}"
        );
        let pid: u32 = std::fs::read_to_string(&pid_file)
            .expect("the grandchild started")
            .trim()
            .parse()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while crate::file_drop::process_can_answer(pid) {
            assert!(
                Instant::now() < deadline,
                "the grandchild outlived the command's group"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_grandchild_holding_the_pipe_open_cannot_outlast_the_cap_plus_the_floor() {
        // The child exits at once, but a background grandchild keeps stdout
        // open for far longer than either bound, so the pipes do not close as
        // the child exits: the call waits for them until the cap, then at
        // most the floor once it sees the child gone, and returns with what
        // it has.
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "printf hello; sleep 30 &"]);
        let start = Instant::now();
        let outcome = run_command_with_timeout(
            cmd,
            ChildGroup::New,
            Duration::from_millis(300),
            Duration::from_millis(100),
            "sh",
        );
        assert!(
            matches!(outcome, CommandOutcome::Completed(_)),
            "the child exited on its own: {outcome:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "a held-open pipe must not outlast the cap plus the floor, took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn a_missing_program_fails_rather_than_timing_out() {
        let cmd = Command::new("dux-no-such-program-9f3a");
        let outcome = run_command_with_timeout(
            cmd,
            ChildGroup::New,
            Duration::from_secs(5),
            DEFAULT_READER_DRAIN,
            "nope",
        );
        assert!(
            matches!(outcome, CommandOutcome::NotFound(_)),
            "a missing program is NotFound, never TimedOut: {outcome:?}"
        );
    }
}
