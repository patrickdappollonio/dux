//! The files of an engine rooted in a scratch directory.

use std::path::Path;

/// The paths of an engine rooted at `root`, every file named as in production.
pub(crate) fn paths_in(root: &Path) -> dux_core::config::DuxPaths {
    dux_core::config::DuxPaths {
        root: root.to_path_buf(),
        config_path: root.join("config.toml"),
        sessions_db_path: root.join("sessions.sqlite3"),
        worktrees_root: root.join("worktrees"),
        lock_path: root.join("dux.lock"),
        socket_path: root.join("dux.sock"),
    }
}
