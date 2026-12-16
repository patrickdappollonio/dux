//! A flood of lines before the log opens keeps a bounded number of them.

#[test]
fn a_flood_before_the_log_opens_is_cut_to_a_bound() {
    let dir = tempfile::tempdir().unwrap();
    let paths = dux_core::config::DuxPaths {
        root: dir.path().to_path_buf(),
        config_path: dir.path().join("config.toml"),
        sessions_db_path: dir.path().join("sessions.sqlite3"),
        worktrees_root: dir.path().join("worktrees"),
        lock_path: dir.path().join("dux.lock"),
        socket_path: dir.path().join("dux.sock"),
    };
    let logging = dux_core::config::LoggingConfig {
        path: dir.path().join("dux.log").to_string_lossy().into_owned(),
        ..Default::default()
    };
    for n in 0..100_000 {
        dux_core::logger::warn(&format!("flood line {n}"));
    }
    let _ = dux_core::logger::init(&logging, &paths);
    let log = std::fs::read_to_string(dir.path().join("dux.log")).unwrap_or_default();
    let kept = log.matches("flood line").count();
    assert!(kept > 0, "some of the flood is kept:\n{log}");
    assert!(kept <= 1_000, "{kept} lines kept");
}
