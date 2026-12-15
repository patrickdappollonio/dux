//! Test-only helpers shared by the REST route modules' `#[cfg(test)]` suites:
//! a minimal headless engine handle plus a plain router builder. With no
//! password in the test config, the auth layer lets every route through.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use axum::Router;
use dux_core::test_scratch::ScratchDir;

use crate::engine_actor::EngineHandle;
use crate::server;

/// [`crate::bootstrap::bootstrap_engine`] for tests: providers, terminals and the
/// `gh` probe point at stand-ins, so no test execs the developer's real CLI, shell or `gh`.
pub(crate) fn bootstrap_test_engine(
    paths: &dux_core::config::DuxPaths,
) -> anyhow::Result<dux_core::engine::Engine> {
    let mut engine = crate::bootstrap::bootstrap_engine(paths)?;
    dux_core::test_provider::defuse_config(&mut engine.config);
    engine.gh_probe.program = paths.root.join("gh-is-not-installed").into_os_string();
    Ok(engine)
}

/// The paths of an engine rooted at `root`, every file named as in production.
pub(crate) fn test_paths(root: &Path) -> dux_core::config::DuxPaths {
    dux_core::config::DuxPaths {
        root: root.to_path_buf(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    }
}

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub(crate) const TEST_ENGINE_TICK: Duration = Duration::from_millis(5);

/// Start `engine` on its own thread and tie that thread to `scratch`: when the
/// directory drops, whether the test passed or panicked, the engine is shut down
/// and its thread joined before the directory's removal starts, so nothing the
/// engine does can write into a directory that is being removed.
pub(crate) fn spawn_test_engine(
    engine: dux_core::engine::Engine,
    scratch: &ScratchDir,
) -> EngineHandle {
    let (handle, join) =
        crate::engine_actor::spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK);
    tie_engine_to(scratch, &handle, join);
    handle
}

/// Tie an engine thread a test started itself to `scratch`, as
/// [`spawn_test_engine`] does for the one it starts.
pub(crate) fn tie_engine_to(
    scratch: &ScratchDir,
    handle: &EngineHandle,
    join: std::thread::JoinHandle<()>,
) {
    let to_stop = handle.clone();
    scratch.stop_before_removal(move || stop_engine(&to_stop, join));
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

/// A minimal headless engine handle rooted at `tmp`; routing-only tests never
/// drive a real agent through it.
pub(crate) fn test_engine_handle(tmp: &ScratchDir) -> EngineHandle {
    let paths = test_paths(tmp.path());
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
    spawn_test_engine(engine, tmp)
}

/// An engine-backed router over a fresh scratch dir; keep the returned
/// `ScratchDir` alive for the test's duration.
pub(crate) fn router_no_auth() -> (ScratchDir, Router) {
    let tmp = ScratchDir::new();
    let router = server::router(test_engine_handle(&tmp));
    (tmp, router)
}

/// Serve the plain router on a real loopback server at an ephemeral port for
/// HTTP and WebSocket requests; keep the returned `ScratchDir` alive.
pub(crate) async fn boot_plain_test_server() -> (ScratchDir, SocketAddr) {
    let tmp = ScratchDir::new();
    let app = server::router(test_engine_handle(&tmp));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    (tmp, addr)
}

/// A managed agent of project `p1`, for a test that seeds an engine by hand
/// before the actor starts. Its worktree path does not exist.
pub(crate) fn sample_agent(id: &str) -> dux_core::model::AgentSession {
    let now = chrono::Utc::now();
    dux_core::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: dux_core::model::ProviderKind::new("claude"),
        title: Some(format!("{id}-title")),
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: false,
        status: dux_core::model::SessionStatus::Detached,
        created_at: now,
        updated_at: now,
        last_focused_tab: None,
        workspace: dux_core::model::AgentWorkspace::Managed(dux_core::model::ManagedWorkspace {
            project_id: "p1".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "feat".to_string(),
            initial_branch: "feat".to_string(),
            branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
            worktree_path: format!("/tmp/{id}-worktree"),
        }),
    }
}

/// [`bootstrap_test_engine`] rooted at `tmp`, before an actor owns it, so a
/// test can put state in it by hand first.
pub(crate) fn unstarted_test_engine(tmp: &Path) -> dux_core::engine::Engine {
    let paths = test_paths(tmp);
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    bootstrap_test_engine(&paths).unwrap()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_test_boot_cannot_launch_a_real_agent_cli() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let paths = super::test_paths(tmp.path());
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = super::bootstrap_test_engine(&paths).unwrap();
        dux_core::test_provider::assert_fixture_config_is_harmless(&engine.config);
    }
}
