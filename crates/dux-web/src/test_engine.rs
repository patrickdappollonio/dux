//! The engine thread a web test runs against, and the stop that ends it before
//! the test's scratch directory is removed. Compiled for this crate's own tests
//! and, under `test-support`, for the integration tests in `tests/`, so both
//! start and stop engines the same way.

use std::io::Write as _;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dux_core::engine::Engine;
use dux_core::test_scratch::ScratchDir;

use crate::engine_actor::{EngineHandle, spawn_engine_thread_with_tick};

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub const TEST_ENGINE_TICK: Duration = Duration::from_millis(5);

/// How long a stop waits for the engine to wind down and its thread to end. The
/// wind-down finishes the worktree removals a delete started, which on a loaded
/// machine takes seconds; a wedged engine is told apart by this bound.
const STOP_BOUND: Duration = Duration::from_secs(60);

/// How often a stop looks whether the engine's thread has ended.
const JOIN_POLL: Duration = Duration::from_millis(10);

/// Start `engine` on its own thread, shut down and joined when `scratch` drops,
/// before the directory's removal starts, also when the test panics.
/// `scratch` must be the directory the engine's data lives in.
pub fn spawn_test_engine(engine: Engine, scratch: &ScratchDir) -> EngineHandle {
    let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    tie_engine_to(scratch, &handle, join);
    handle
}

/// Tie an engine thread a test started itself to `scratch`, as
/// [`spawn_test_engine`] does for the one it starts.
///
/// # Panics
///
/// The stop panics, naming what happened, when the engine does not shut down
/// and end its thread within a bound, unless the test is already unwinding.
pub fn tie_engine_to(scratch: &ScratchDir, handle: &EngineHandle, join: JoinHandle<()>) {
    let to_stop = handle.clone();
    scratch.stop_before_removal(move || {
        let Err(failure) = stop_engine(&to_stop, join, STOP_BOUND) else {
            return;
        };
        // A panic while the test already unwinds would abort the process.
        if std::thread::panicking() {
            let _ = writeln!(std::io::stderr().lock(), "{failure}");
        } else {
            panic!("{failure}");
        }
    });
}

/// Shut the engine down and wait for its thread to end, all within `bound`.
/// The engine's wind-down finishes the worktree removals a delete started, so
/// none outlives the directory the caller removes next.
pub(crate) fn stop_engine(
    handle: &EngineHandle,
    join: JoinHandle<()>,
    bound: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + bound;
    // The drop that calls this may run on a thread inside the test's runtime,
    // which refuses to block on a future; a thread of its own is outside it.
    let asked = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_time()
                    .build()
                    .map_err(|err| {
                        format!("could not build a runtime to shut the test engine down: {err}")
                    })?;
                runtime
                    .block_on(async { tokio::time::timeout(bound, handle.shutdown()).await })
                    .map_err(|_| {
                        format!("the test engine did not answer a shutdown within {bound:?}")
                    })
            })
            .join()
            .unwrap_or_else(|_| Err("the thread that shuts the test engine down panicked".into()))
    });
    while !join.is_finished() && Instant::now() < deadline {
        std::thread::sleep(JOIN_POLL);
    }
    if !join.is_finished() {
        return asked.and(Err(format!(
            "the test engine's thread did not end within {bound:?} of its shutdown"
        )));
    }
    // A thread that panicked has ended all the same.
    let _ = join.join();
    asked
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(300);

    /// An engine nobody drives: a request is accepted and never answered.
    fn handle_nobody_answers(scratch: &ScratchDir) -> (EngineHandle, impl Sized) {
        let engine = crate::test_support::unstarted_test_engine(scratch.path());
        crate::engine_actor::build_actor_channels(&engine)
    }

    /// An engine that never answers a shutdown fails the stop in time, saying so.
    #[test]
    fn a_stop_the_engine_never_answers_fails_within_its_bound() {
        let scratch = ScratchDir::new();
        let (handle, _ends) = handle_nobody_answers(&scratch);
        let ended = std::thread::spawn(|| {});

        let started = Instant::now();
        let failure = stop_engine(&handle, ended, SHORT).expect_err("a shutdown nobody answers");

        assert!(failure.contains("did not answer a shutdown"), "{failure}");
        assert!(started.elapsed() < Duration::from_secs(10), "{failure}");
    }

    /// An engine thread that outlives its shutdown fails the stop in time, saying so.
    #[test]
    fn a_stop_whose_thread_never_ends_fails_within_its_bound() {
        let scratch = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(scratch.path());
        let (handle, real) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let wedged = std::thread::spawn(move || {
            let _ = held.recv();
        });

        let started = Instant::now();
        let failure = stop_engine(&handle, wedged, SHORT).expect_err("a thread that never ends");
        let elapsed = started.elapsed();

        drop(release);
        real.join().expect("the real engine thread ended");
        assert!(failure.contains("thread did not end"), "{failure}");
        assert!(elapsed < Duration::from_secs(10), "{failure}");
    }

    /// A removal worker a delete started has finished by the time the scratch
    /// directory of its engine is gone, so it cannot write into the removed folder.
    #[test]
    fn dropping_the_scratch_dir_waits_for_a_removal_worker_the_engine_holds() {
        let scratch = ScratchDir::new();
        let mut engine = crate::test_support::unstarted_test_engine(scratch.path());
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_finished = std::sync::Arc::clone(&finished);
        engine.removal_workers.push(std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            worker_finished.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let _handle = spawn_test_engine(engine, &scratch);

        drop(scratch);

        assert!(
            finished.load(std::sync::atomic::Ordering::SeqCst),
            "the scratch directory was removed while a removal worker was still running"
        );
    }

    /// A stop that succeeds says nothing.
    #[test]
    fn a_stop_of_a_healthy_engine_succeeds() {
        let scratch = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(scratch.path());
        let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);

        assert_eq!(stop_engine(&handle, join, STOP_BOUND), Ok(()));
    }
}
