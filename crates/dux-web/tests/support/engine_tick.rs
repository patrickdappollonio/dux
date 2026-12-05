//! The engine loop tick every route integration test boots its engine with.

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub(crate) const TEST_ENGINE_TICK: std::time::Duration = std::time::Duration::from_millis(5);
