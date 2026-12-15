//! Booting the engine thread every route integration test runs against.

use dux_core::test_scratch::ScratchDir;
use dux_web::engine_actor::{EngineHandle, spawn_engine_thread_with_tick};

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub(crate) const TEST_ENGINE_TICK: std::time::Duration = std::time::Duration::from_millis(5);

/// Start `engine` on its own thread, shut down and joined when `scratch` drops,
/// before the directory's removal starts, also when the test panics.
pub(crate) fn spawn_test_engine(
    engine: dux_core::engine::Engine,
    scratch: &ScratchDir,
) -> EngineHandle {
    let (handle, join) = spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    let to_stop = handle.clone();
    scratch.stop_before_removal(move || stop_engine(&to_stop, join));
    handle
}

/// Shut the engine down and wait for its thread to end.
fn stop_engine(handle: &EngineHandle, join: std::thread::JoinHandle<()>) {
    // The drop that calls this may run on a thread inside the test's runtime,
    // which refuses to block on a future; a thread of its own is outside it.
    std::thread::scope(|scope| {
        scope.spawn(|| {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread().build() {
                runtime.block_on(handle.shutdown());
            }
        });
    });
    // A thread that panicked has ended all the same.
    let _ = join.join();
}
