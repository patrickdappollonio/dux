//! A warning the config load writes before dux.log is open lands in dux.log
//! once it opens, in order and with the time it was raised.

#[test]
fn lines_logged_before_the_log_opens_reach_it_in_order_with_their_own_time() {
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

    dux_core::logger::warn("first before the log");
    std::thread::sleep(std::time::Duration::from_millis(30));
    dux_core::logger::error("second before the log");
    std::thread::sleep(std::time::Duration::from_millis(30));
    let _ = dux_core::logger::init(&logging, &paths);
    dux_core::logger::warn("after the log");

    let log = std::fs::read_to_string(dir.path().join("dux.log")).unwrap_or_default();
    let at = |needle: &str| {
        log.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} is missing from:\n{log}"))
    };
    assert!(at("first before the log") < at("second before the log"));
    assert!(at("second before the log") < at("after the log"));

    let stamp = |needle: &str| {
        let line = log.lines().find(|l| l.contains(needle)).unwrap();
        chrono::DateTime::parse_from_rfc3339(line.split_whitespace().next().unwrap()).unwrap()
    };
    assert!(
        stamp("second before the log") - stamp("first before the log")
            >= chrono::Duration::milliseconds(25),
        "a held line keeps the time it was raised:\n{log}"
    );
    assert!(
        stamp("after the log") - stamp("second before the log")
            >= chrono::Duration::milliseconds(25),
        "{log}"
    );
}
