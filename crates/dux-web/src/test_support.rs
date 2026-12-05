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

/// Engine loop tick for web tests, so sequential requests do not each wait the
/// 50 ms production tick.
pub(crate) const TEST_ENGINE_TICK: Duration = Duration::from_millis(5);

pub(crate) fn spawn_test_engine(
    engine: dux_core::engine::Engine,
) -> (EngineHandle, std::thread::JoinHandle<()>) {
    crate::engine_actor::spawn_engine_thread_with_tick(engine, TEST_ENGINE_TICK)
}

/// A minimal headless engine handle rooted at `tmp`; routing-only tests never
/// drive a real agent through it.
pub(crate) fn test_engine_handle(tmp: &Path) -> EngineHandle {
    let paths = dux_core::config::DuxPaths {
        root: tmp.to_path_buf(),
        config_path: tmp.join("config.toml"),
        sessions_db_path: tmp.join("sessions.sqlite3"),
        worktrees_root: tmp.join("worktrees"),
        lock_path: tmp.join("dux.lock"),
        socket_path: tmp.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    let engine = crate::test_support::bootstrap_test_engine(&paths).unwrap();
    let (handle, _join) = spawn_test_engine(engine);
    handle
}

/// An engine-backed router over a fresh scratch dir; keep the returned
/// `ScratchDir` alive for the test's duration.
pub(crate) fn router_no_auth() -> (ScratchDir, Router) {
    let tmp = ScratchDir::new();
    let router = server::router(test_engine_handle(tmp.path()));
    (tmp, router)
}

/// Serve the plain router on a real loopback server at an ephemeral port for
/// HTTP and WebSocket requests; keep the returned `ScratchDir` alive.
pub(crate) async fn boot_plain_test_server() -> (ScratchDir, SocketAddr) {
    let tmp = ScratchDir::new();
    let app = server::router(test_engine_handle(tmp.path()));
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
    let paths = dux_core::config::DuxPaths {
        root: tmp.to_path_buf(),
        config_path: tmp.join("config.toml"),
        sessions_db_path: tmp.join("sessions.sqlite3"),
        worktrees_root: tmp.join("worktrees"),
        lock_path: tmp.join("dux.lock"),
        socket_path: tmp.join("dux.sock"),
    };
    std::fs::create_dir_all(&paths.worktrees_root).unwrap();
    bootstrap_test_engine(&paths).unwrap()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_test_boot_cannot_launch_a_real_agent_cli() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = dux_core::config::DuxPaths {
            root: tmp.path().to_path_buf(),
            config_path: tmp.path().join("config.toml"),
            sessions_db_path: tmp.path().join("sessions.sqlite3"),
            worktrees_root: tmp.path().join("worktrees"),
            lock_path: tmp.path().join("dux.lock"),
            socket_path: tmp.path().join("dux.sock"),
        };
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        let engine = super::bootstrap_test_engine(&paths).unwrap();
        dux_core::test_provider::assert_fixture_config_is_harmless(&engine.config);
    }
}
