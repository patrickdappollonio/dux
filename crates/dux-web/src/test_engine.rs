//! The engine thread a web test runs against, and the stop that ends it before
//! the test's scratch directory is removed. Compiled for this crate's own tests
//! and, under `test-support`, for the integration tests in `tests/`, so both
//! start and stop engines the same way.

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dux_core::engine::Engine;
use dux_core::test_scratch::ScratchDir;

use crate::engine_actor::{EngineHandle, spawn_engine_thread_with_tick};

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub const TEST_ENGINE_TICK: Duration = Duration::from_millis(5);

/// How long a stop waits for the engine's thread to end once the engine has
/// answered its shutdown, which is all that is left of the wind-down by then.
const END_BOUND: Duration = Duration::from_secs(30);

/// How often a stop looks whether the engine's thread has ended.
const JOIN_POLL: Duration = Duration::from_millis(10);

/// The shutdown grace `engine` winds down at, the one its actor reads from the
/// `[server]` table, so a stop is bounded by what this engine does.
pub fn shutdown_grace_of(engine: &Engine) -> Duration {
    dux_core::config::shutdown_grace(engine.config.server.shutdown_timeout_seconds)
}

/// How long a stop waits for the engine to answer its shutdown at `grace`. The
/// engine answers after it has wound down, which includes the worktree removals a
/// delete started and the longest the quit lets that take, then the flush of the
/// focused tab's writes; a healthy stop answers at once, so only a wedged engine
/// waits this long.
fn answer_bound(grace: Duration) -> Duration {
    dux_core::engine::quit_wind_down_bound(grace) + dux_core::engine::FOCUSED_TAB_FLUSH_BOUND
}

/// The two waits of a stop: for the engine's answer to its shutdown, and then for
/// its thread to end.
#[derive(Clone, Copy)]
pub(crate) struct StopBounds {
    pub(crate) answer: Duration,
    pub(crate) end: Duration,
}

/// Start `engine` on its own thread, shut down and joined when `scratch` drops,
/// before the directory's removal starts, also when the test panics.
/// `scratch` must be the directory the engine's data lives in.
pub fn spawn_test_engine(engine: Engine, scratch: &ScratchDir) -> EngineHandle {
    let grace = shutdown_grace_of(&engine);
    // Registered first, so it runs after the engine's stop: the start path gives the process
    // registry a writer thread and a prune that outlive the test, and nothing may write into
    // the folder as it is removed.
    let registry = engine.process_registry.clone();
    scratch.stop_before_removal(move || {
        if registry.stop_saving_for_tests(Duration::from_secs(10)) {
            Ok(())
        } else {
            Err("the process registry was still saving when the test's folder went".to_string())
        }
    });
    let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    tie_engine_to(scratch, &handle, join, grace);
    handle
}

/// Tie an engine thread a test started itself to `scratch`, as
/// [`spawn_test_engine`] does for the one it starts.
///
/// The test fails, naming what happened, when the engine does not shut down and
/// end its thread within a bound; the scratch directory says so after its removal.
pub fn tie_engine_to(
    scratch: &ScratchDir,
    handle: &EngineHandle,
    join: JoinHandle<()>,
    grace: Duration,
) {
    let to_stop = handle.clone();
    scratch.stop_before_removal(move || {
        let bounds = StopBounds {
            answer: answer_bound(grace),
            end: END_BOUND,
        };
        stop_engine(&to_stop, join, bounds)
    });
}

/// Shut the engine down and wait for its thread to end, each within its bound.
/// The engine's wind-down finishes the worktree removals a delete started, so
/// none outlives the directory the caller removes next.
pub(crate) fn stop_engine(
    handle: &EngineHandle,
    join: JoinHandle<()>,
    bounds: StopBounds,
) -> Result<(), String> {
    stop_engine_on(handle, join, bounds, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
    })
}

/// [`stop_engine`] on the runtime `build_runtime` makes.
fn stop_engine_on(
    handle: &EngineHandle,
    join: JoinHandle<()>,
    bounds: StopBounds,
    build_runtime: impl FnOnce() -> std::io::Result<tokio::runtime::Runtime> + Send,
) -> Result<(), String> {
    // The drop that calls this may run on a thread inside the test's runtime,
    // which refuses to block on a future; a thread of its own is outside it.
    let asked: Result<Result<(), String>, String> = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let runtime = build_runtime().map_err(|err| {
                    format!("could not build a runtime to shut the test engine down: {err}")
                })?;
                Ok(runtime
                    .block_on(async {
                        tokio::time::timeout(bounds.answer, handle.shutdown()).await
                    })
                    .map_err(|_| {
                        format!(
                            "the test engine did not answer a shutdown within {:?}",
                            bounds.answer
                        )
                    }))
            })
            .join()
            .unwrap_or_else(|_| {
                Err("the thread that shuts the test engine down panicked".to_string())
            })
    });
    // Without a shutdown asked there is nothing to wait for the end of.
    let asked = asked?;
    let deadline = Instant::now() + bounds.end;
    while !join.is_finished() && Instant::now() < deadline {
        std::thread::sleep(JOIN_POLL);
    }
    if !join.is_finished() {
        return asked.and(Err(format!(
            "the test engine's thread did not end within {:?} of its shutdown",
            bounds.end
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
        let bounds = StopBounds {
            answer: SHORT,
            end: SHORT,
        };

        let started = Instant::now();
        let failure = stop_engine(&handle, ended, bounds).expect_err("a shutdown nobody answers");

        assert!(failure.contains("did not answer a shutdown"), "{failure}");
        assert!(started.elapsed() < Duration::from_secs(10), "{failure}");
    }

    /// An engine thread that outlives its shutdown fails the stop in time, saying
    /// so. The engine answers within a bound far longer than the wait for its
    /// thread, so a loaded machine that is slow to answer cannot turn this into
    /// the other failure.
    #[test]
    fn a_stop_whose_thread_never_ends_fails_within_its_bound() {
        let scratch = ScratchDir::new();
        let engine = crate::test_support::unstarted_test_engine(scratch.path());
        let (handle, real) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let wedged = std::thread::spawn(move || {
            let _ = held.recv();
        });
        let bounds = StopBounds {
            answer: Duration::from_secs(120),
            end: SHORT,
        };

        let started = Instant::now();
        let failure = stop_engine(&handle, wedged, bounds).expect_err("a thread that never ends");
        let elapsed = started.elapsed();

        drop(release);
        real.join().expect("the real engine thread ended");
        assert!(failure.contains("thread did not end"), "{failure}");
        assert!(
            elapsed < Duration::from_secs(120),
            "{failure} after {elapsed:?}"
        );
    }

    /// A runtime that cannot be built fails the stop at once, saying so, instead
    /// of waiting out a thread nobody asked to end.
    #[test]
    fn a_stop_whose_runtime_cannot_be_built_fails_at_once() {
        let scratch = ScratchDir::new();
        let (handle, _ends) = handle_nobody_answers(&scratch);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let wedged = std::thread::spawn(move || {
            let _ = held.recv();
        });
        let bounds = StopBounds {
            answer: Duration::from_secs(120),
            end: Duration::from_secs(120),
        };

        let started = Instant::now();
        let failure = stop_engine_on(&handle, wedged, bounds, || {
            Err(std::io::Error::other("no threads left"))
        })
        .expect_err("a runtime that cannot be built");
        let elapsed = started.elapsed();

        drop(release);
        assert!(failure.contains("could not build a runtime"), "{failure}");
        assert!(failure.contains("no threads left"), "{failure}");
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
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
        let grace = shutdown_grace_of(&engine);
        let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);

        let bounds = StopBounds {
            answer: answer_bound(grace),
            end: END_BOUND,
        };

        assert_eq!(stop_engine(&handle, join, bounds), Ok(()));
    }
}
