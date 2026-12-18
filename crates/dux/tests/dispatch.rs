//! Runs the built `dux` binary through its real command dispatch. Every run
//! gets its own empty `DUX_HOME`, so nothing here touches a real config folder,
//! and `stdin` is closed so a command that wrongly fell through to the terminal
//! UI fails instead of waiting for a keyboard.

use std::process::{Command, Output, Stdio};

struct Run {
    out: Output,
}

impl Run {
    fn code(&self) -> i32 {
        self.out.status.code().expect("exited normally")
    }
    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.out.stdout).into_owned()
    }
    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.out.stderr).into_owned()
    }
}

/// An empty config folder, removed when the test that made it ends.
struct Home(tempfile::TempDir);

impl std::ops::Deref for Home {
    type Target = std::path::Path;

    fn deref(&self) -> &std::path::Path {
        self.0.path()
    }
}

fn home(test: &str) -> Home {
    let dir = tempfile::Builder::new()
        .prefix(&format!("dux-dispatch-{test}-"))
        .tempdir()
        .expect("make the config folder");
    Home(dir)
}

fn dux(test: &str, args: &[&str]) -> Run {
    dux_in(&home(test), args, &[])
}

/// Run dux on `dir` as it stands, with `env` set and no `DUX_REMOTE` from
/// the shell running the tests.
fn dux_in(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)]) -> Run {
    let out = Command::new(env!("CARGO_BIN_EXE_dux"))
        .args(args)
        .env("DUX_HOME", dir)
        .env_remove("DUX_REMOTE")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("the dux binary runs");
    Run { out }
}

#[test]
fn version_prints_the_version_and_exits_zero() {
    let run = dux("version", &["--version"]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(run.stdout().starts_with("dux 0.1.0"), "{}", run.stdout());
}

#[test]
fn an_unknown_top_level_command_is_a_usage_error() {
    let run = dux("unknown", &["frobnicate"]);
    assert_eq!(run.code(), 2);
    assert!(run.stderr().contains("frobnicate"), "{}", run.stderr());
    assert!(run.stderr().contains("Usage:"), "{}", run.stderr());
}

#[test]
fn an_unknown_config_subcommand_keeps_its_message_and_exit_one() {
    let run = dux("config-bogus", &["config", "bogus"]);
    assert_eq!(run.code(), 1);
    assert_eq!(
        run.stderr(),
        "Error: unknown config subcommand: bogus\nRun `dux config --help` for usage.\n"
    );
}

#[test]
fn config_set_reaches_the_config_codes_own_refusal_for_a_negative_value() {
    let run = dux(
        "config-negative",
        &["config", "set", "ui.left_width_pct", "-1"],
    );
    assert_eq!(run.code(), 1);
    assert_eq!(
        run.stderr(),
        "Error: ui.left_width_pct cannot be -1: invalid value: integer `-1`, expected u16\n"
    );
}

#[test]
fn config_set_with_an_unknown_flag_gives_the_config_codes_flag_message() {
    let run = dux(
        "config-flag",
        &["config", "set", "server.port", "4000", "--bogus"],
    );
    assert_eq!(run.code(), 1);
    assert_eq!(
        run.stderr(),
        "Error: unknown flag (not repeated, in case it holds a value): `dux config get` takes --show and `dux config set` takes --stdin\n"
    );
}

#[test]
fn config_help_is_the_config_codes_own_help_and_says_what_reset_removes() {
    let run = dux("config-help", &["config", "--help"]);
    assert_eq!(run.code(), 0);
    assert!(
        run.stdout()
            .starts_with("dux config: manage the dux configuration file"),
        "{}",
        run.stdout()
    );
    assert!(run.stdout().contains("saved remotes"), "{}", run.stdout());
}

#[test]
fn a_nested_command_prints_its_own_help() {
    let run = dux("tabs-help", &["agents", "tabs", "ls", "--help"]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().contains("Usage: dux agents tabs ls"),
        "{}",
        run.stdout()
    );
}

#[test]
fn top_level_help_lists_the_commands_the_variables_and_the_exit_codes() {
    let run = dux("top-help", &["--help"]);
    assert_eq!(run.code(), 0);
    let help = run.stdout();
    for needle in [
        "server",
        "config",
        "projects",
        "agents",
        "terminals",
        "macros",
        "operations",
        "reload",
        "--remote",
        "--local",
        "DUX_HOME",
        "DUX_REMOTE",
        "1  the change failed",
        "2  the command line is wrong",
        "3  refused",
        "4  dux isn't running",
        "5  the remote asks for its password",
        "6  the outcome is unknown",
    ] {
        assert!(help.contains(needle), "missing {needle}:\n{help}");
    }
}

#[test]
fn server_help_describes_the_server_and_its_flags() {
    let run = dux("server-help", &["server", "-h"]);
    assert_eq!(run.code(), 0);
    let help = run.stdout();
    for needle in [
        "--bind",
        "--port",
        "--no-tailscale",
        "dux config set server.auth.password",
    ] {
        assert!(help.contains(needle), "missing {needle}:\n{help}");
    }
}

#[test]
fn server_flags_are_checked_before_anything_starts() {
    for args in [
        &["server", "--port", "notaport"][..],
        &["server", "--bind", "a:1", "--bind", "b:2"][..],
        &["server", "--what-is-this"][..],
        &["server", "--port", "9", "logs"][..],
    ] {
        let run = dux("server-bad", args);
        assert_eq!(run.code(), 2, "{args:?}: {}", run.stderr());
    }
}

#[test]
fn remote_and_local_cannot_be_combined() {
    let run = dux(
        "remote-local",
        &["--local", "--remote", "box", "projects", "ls"],
    );
    assert_eq!(run.code(), 2);
}

#[test]
fn resource_commands_answer_with_no_dux_running_and_never_create_the_database() {
    const NOT_RUNNING: &str =
        "This machine's dux isn't running. Start it with dux or dux server, then try again.\n";
    for (args, code, stdout, stderr) in [
        (&["projects", "ls"][..], 4, "", NOT_RUNNING),
        (&["projects", "list"][..], 4, "", NOT_RUNNING),
        (
            &["projects", "worktrees", "ls", "p"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (&["agents", "rm", "a"][..], 4, "", NOT_RUNNING),
        (&["agents", "remove", "a", "--yes"][..], 4, "", NOT_RUNNING),
        (
            &["agents", "rename", "a", "b", "--yes"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "set", "a", "--auto-reopen"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "tabs", "stop", "a", "t"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "tabs", "set", "a", "t", "--provider", "codex"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["projects", "set", "p", "--provider", "codex"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (&["terminals", "ls", "-q"][..], 4, "", NOT_RUNNING),
        (&["reload"][..], 4, "", NOT_RUNNING),
        (
            &["projects", "set-base", "p", "main", "--yes"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["projects", "startup", "logs", "p"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "recreate", "a", "--yes"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "stop", "a", "--force", "--yes"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "startup", "rerun", "a", "--yes"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["agents", "startup", "logs", "a", "--list"][..],
            4,
            "",
            NOT_RUNNING,
        ),
        (
            &["macros", "show", "m"][..],
            1,
            "",
            "no macro has the id or name m\n",
        ),
        (&["env", "ls", "--show"][..], 0, "NAME   VALUE\n", ""),
        (&["server", "connections", "ls"][..], 4, "", NOT_RUNNING),
        (&["operations", "show", "op1"][..], 4, "", NOT_RUNNING),
    ] {
        let dir = home("no-dux");
        let run = dux_in(&dir, args, &[]);
        assert_eq!(run.code(), code, "{args:?}: {}", run.stderr());
        assert_eq!(run.stderr(), stderr, "{args:?}");
        assert_eq!(run.stdout(), stdout, "{args:?}");
        assert!(!dir.join("sessions.sqlite3").exists(), "{args:?}");
    }
}

#[test]
fn ordering_commands_answer_with_no_dux_running_and_never_create_the_database() {
    for args in [
        &["projects", "move", "p", "top"][..],
        &["agents", "move", "a", "top"][..],
        &["agents", "sort", "manual"][..],
        &["agents", "tabs", "move", "a", "t", "top"][..],
        &["terminals", "move", "t", "top"][..],
    ] {
        let dir = home("no-dux-ordering");
        let run = dux_in(&dir, args, &[]);
        assert_eq!(run.code(), 4, "{args:?}: {}", run.stderr());
        assert_eq!(
            run.stderr(),
            "This machine's dux isn't running. Start it with dux or dux server, then try again.\n",
            "{args:?}"
        );
        assert_eq!(run.stdout(), "", "{args:?}");
        assert!(!dir.join("sessions.sqlite3").exists(), "{args:?}");
    }
}

#[test]
fn remotes_are_saved_listed_made_default_and_forgotten() {
    let dir = home("remotes");
    let run = dux_in(
        &dir,
        &["remote", "add", "lan", "http://192.168.1.20:3890"],
        &[],
    );
    assert_eq!(run.code(), 2);
    assert!(run.stderr().contains("--insecure"), "{}", run.stderr());
    assert!(!dir.join("remotes.toml").exists());

    let run = dux_in(
        &dir,
        &["remote", "add", "home", "http://127.0.0.1:3890/"],
        &[],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux_in(
        &dir,
        &[
            "remote",
            "add",
            "lan",
            "http://192.168.1.20:3890",
            "--insecure",
        ],
        &[],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux_in(&dir, &["remote", "default", "lan"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());

    let run = dux_in(&dir, &["remote", "ls", "-q"], &[]);
    assert_eq!(run.stdout(), "home\nlan\n");
    let run = dux_in(&dir, &["remote", "list", "--format", "json"], &[]);
    let listed: serde_json::Value = serde_json::from_str(&run.stdout()).expect("one array");
    assert_eq!(listed[0]["url"], "http://127.0.0.1:3890");
    assert_eq!(listed[1]["default"], true);
    assert_eq!(listed[1]["insecure"], true);

    let run = dux_in(&dir, &["remote", "rm", "lan"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux_in(&dir, &["remote", "ls"], &[]);
    assert_eq!(run.stdout().lines().count(), 2, "{}", run.stdout());
    assert!(run.stdout().starts_with("NAME "), "{}", run.stdout());
    let saved = std::fs::read_to_string(dir.join("remotes.toml")).unwrap();
    assert!(!saved.contains("default"), "{saved}");
}

#[test]
fn config_refuses_a_selected_remote_or_an_unreadable_remotes_file_and_touches_nothing() {
    let saved_default =
        "default = \"work\"\n\n[remotes.work]\nurl = \"https://work.example.com\"\n";
    let flag = "dux config edits this machine's config.toml, and --remote box names another \
                machine; run it without --remote\n";
    let variable = "dux config edits this machine's config.toml, and DUX_REMOTE selects work; \
                    run \"dux --local config …\" to go ahead, or unset DUX_REMOTE\n";
    let default = "dux config edits this machine's config.toml, and work is the saved default \
                   remote; run \"dux --local config …\" to go ahead, or \"dux remote default \
                   --unset\" to clear the default\n";
    for (case, args, env, remotes, refusal) in [
        (
            "flag",
            &["--remote", "box", "config", "set", "server.port", "4000"][..],
            &[][..],
            None,
            flag,
        ),
        (
            "variable",
            &["config", "set", "ui.theme", "x"][..],
            &[("DUX_REMOTE", "work")][..],
            None,
            variable,
        ),
        (
            "default",
            &["config", "set", "ui.theme", "x"][..],
            &[][..],
            Some(saved_default),
            default,
        ),
        (
            "default-reset",
            &["config", "reset"][..],
            &[][..],
            Some(saved_default),
            default,
        ),
    ] {
        let dir = home(&format!("config-remote-{case}"));
        if let Some(text) = remotes {
            std::fs::write(dir.join("remotes.toml"), text).unwrap();
        }
        let run = dux_in(&dir, args, env);
        assert_eq!(run.code(), 2, "{case}: {}", run.stderr());
        assert_eq!(run.stderr(), refusal, "{case}");
        assert_eq!(run.stdout(), "", "{case}");
        assert!(!dir.join("config.toml").exists(), "{case}");
        if remotes.is_some() {
            assert!(dir.join("remotes.toml").exists(), "{case}");
        }
    }
    let dir = home("config-remote-local");
    let run = dux_in(
        &dir,
        &["--local", "config", "set", "ui.theme", "dux_dark"],
        &[("DUX_REMOTE", "work")],
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(dir.join("config.toml").exists());

    // A remotes.toml that cannot be read stops a config command that would
    // read it, naming the file and both ways on.
    let dir = home("config-remotes-broken");
    std::fs::write(dir.join("remotes.toml"), "default = [\n").unwrap();
    let run = dux_in(&dir, &["config", "set", "ui.theme", "x"], &[]);
    assert_eq!(run.code(), 1, "{}", run.stderr());
    for needle in ["remotes.toml", "dux --local config", "dux config reset"] {
        assert!(run.stderr().contains(needle), "{needle}: {}", run.stderr());
    }
    assert!(!dir.join("config.toml").exists());
    // `--local` never reads it, and a reset goes ahead past it because it
    // removes the file.
    let run = dux_in(&dir, &["--local", "config", "path"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux_in(&dir, &["config", "reset"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(!dir.join("remotes.toml").exists(), "the reset removed it");
}

#[test]
fn config_with_local_runs_as_normal() {
    let run = dux("config-local", &["--local", "config", "path"]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(run.stdout().ends_with("config.toml\n"), "{}", run.stdout());
}

#[test]
fn global_flags_work_beside_a_server_subcommand() {
    let run = dux("server-remote-logs", &["server", "--remote", "box", "logs"]);
    assert_eq!(
        run.stderr(),
        "no remote is saved as box; \"dux remote ls\" lists the saved ones\n"
    );
    assert_eq!(run.code(), 2);
}

#[test]
fn server_logs_with_dux_stopped_print_the_files_last_lines_from_the_file_the_config_names() {
    let dir = home("stopped-logs");
    // Before dux has ever served there is no file: nothing is printed, and
    // the person is told why.
    let run = dux_in(&dir, &["server", "logs"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "");
    assert!(
        run.stderr().contains("There is no server log at"),
        "{}",
        run.stderr()
    );

    std::fs::write(dir.join("server.log"), "one\ntwo\nthree\nfour\n").unwrap();
    let run = dux_in(&dir, &["server", "logs", "--lines", "2"], &[]);
    assert_eq!((run.code(), run.stdout().as_str()), (0, "three\nfour\n"));
    let run = dux_in(&dir, &["server", "logs"], &[]);
    assert_eq!(run.stdout(), "one\ntwo\nthree\nfour\n");

    std::fs::write(
        dir.join("config.toml"),
        "[server]\nlog_path = \"elsewhere.log\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("elsewhere.log"), "named\n").unwrap();
    let run = dux_in(&dir, &["server", "logs"], &[]);
    assert_eq!(run.stdout(), "named\n");
    assert!(!dir.join("sessions.sqlite3").exists());
}

#[test]
fn a_macro_or_env_change_with_no_terminal_and_no_yes_is_refused_and_writes_nothing() {
    const UNCONFIRMED: &str = "add --yes";
    const NOT_A_NAME: &str = "That is not a valid environment variable name";
    for (args, code, says) in [
        (&["macros", "add", "m", "hello"][..], 3, UNCONFIRMED),
        (&["macros", "rm", "m"][..], 3, UNCONFIRMED),
        (&["macros", "remove", "m"][..], 3, UNCONFIRMED),
        (&["env", "set", "TOKEN", "--stdin"][..], 3, UNCONFIRMED),
        (&["env", "rm", "TOKEN"][..], 3, UNCONFIRMED),
        // Refused before it is asked or sent, and never repeated.
        (
            &["env", "set", "zz LEAK.x", "--stdin", "--yes"][..],
            2,
            NOT_A_NAME,
        ),
        (&["env", "rm", "zz LEAK.x"][..], 3, UNCONFIRMED),
    ] {
        let dir = home("unconfirmed-edits");
        let run = dux_in(&dir, args, &[]);
        assert_eq!(run.code(), code, "{args:?}: {}", run.stderr());
        assert!(run.stderr().contains(says), "{args:?}: {}", run.stderr());
        assert!(!run.stderr().contains("LEAK"), "{args:?}: {}", run.stderr());
        assert!(!dir.join("config.toml").exists(), "{args:?}");
    }
}

/// A lock that cannot be held while `config.toml` is edited changes nothing,
/// and says what happened, that nothing was changed, and what to do next,
/// naming the lock file's path once.
#[test]
fn a_config_edit_that_cannot_hold_the_lock_says_what_happened_and_what_is_next() {
    let dir = home("config-edit-lock");
    // A folder where the lock file goes cannot be opened as a lock.
    std::fs::create_dir(dir.join("dux.lock")).expect("make the lock path a folder");
    let run = dux_in(&dir, &["macros", "add", "m", "hi", "--yes"], &[]);
    assert_eq!(run.code(), 1, "{}", run.stderr());
    let said = run.stderr();
    let start = format!(
        "Could not keep dux from starting while {} is edited (",
        dir.join("config.toml").display()
    );
    let (rest, cause_and_end) = said.split_once(&start).expect(&said);
    let (cause, end) = cause_and_end.split_once(')').expect(&said);
    assert!(!cause.is_empty(), "{said}");
    assert!(rest.is_empty(), "{said}");
    assert_eq!(
        end,
        format!(
            "), so nothing was changed. Check that this user can write {}, then try again.\n",
            dir.join("dux.lock").display()
        ),
        "{said}"
    );
    let lock = dir.join("dux.lock").display().to_string();
    assert_eq!(said.matches(lock.as_str()).count(), 1, "{said}");
    assert!(!dir.join("config.toml").exists(), "nothing was written");
}

#[test]
fn config_arguments_that_look_like_dux_flags_reach_the_config_code_untouched() {
    for (args, word) in [
        (&["config", "--"][..], "--"),
        (&["config", "--", "path"][..], "--"),
        (&["config", "--local", "path"][..], "--local"),
        (&["config", "--remote=x", "path"][..], "--remote=x"),
    ] {
        let run = dux("config-raw", args);
        assert_eq!(run.code(), 1, "{args:?}");
        assert_eq!(
            run.stderr(),
            format!(
                "Error: unknown config subcommand: {word}\nRun `dux config --help` for usage.\n"
            ),
            "{args:?}"
        );
        assert_eq!(run.stdout(), "", "{args:?}");
    }
}

#[test]
fn a_help_flag_inside_a_config_command_prints_the_config_help() {
    for args in [
        &["config", "get", "--help"][..],
        &["config", "set", "x", "y", "--help"][..],
        &["config", "diff", "--raw", "--help"][..],
        &["config", "set", "k", "v", "-h"][..],
    ] {
        let run = dux("config-inner-help", args);
        assert_eq!(run.code(), 0, "{args:?}: {}", run.stderr());
        assert!(
            run.stdout()
                .starts_with("dux config: manage the dux configuration file"),
            "{args:?}: {}",
            run.stdout()
        );
    }
}

#[test]
fn global_flags_before_config_still_apply_to_it() {
    let run = dux("config-global-before", &["--local", "config", "path"]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux("config-global-before", &["--remote=box", "config", "path"]);
    assert_eq!(run.code(), 2);
}

#[test]
fn a_config_reset_refuses_while_another_dux_holds_the_lock_and_touches_nothing() {
    for (name, args) in [
        ("reset-locked", vec!["config", "reset"]),
        ("reset-all-locked", vec!["config", "reset", "--all"]),
    ] {
        let dir = home(name);
        let _lock = dux_core::lockfile::SingleInstanceLock::acquire(&dir.join("dux.lock"))
            .expect("this test plays the running dux");
        std::fs::write(dir.join("config.toml"), "# mine\n").unwrap();
        std::fs::write(dir.join("sessions.sqlite3"), "not really a database").unwrap();
        let run = dux_in(&dir, &args, &[]);
        assert_eq!(run.code(), 1, "{name}: {}", run.stderr());
        assert!(
            run.stderr()
                .contains("Another dux instance is already running"),
            "{name}: {}",
            run.stderr()
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml")).unwrap(),
            "# mine\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("sessions.sqlite3")).unwrap(),
            "not really a database"
        );
    }
}

type FakeReply = (u16, &'static [(&'static str, &'static str)], &'static str);

/// Answer each request on a socket in `dir` from `reply`, given its method and
/// path, as a running dux would, and hold `dux.lock` naming that socket.
fn serve_as_dux(
    dir: &std::path::Path,
    reply: fn(&str, &str) -> FakeReply,
) -> dux_core::lockfile::SingleInstanceLock {
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Write as _};
    let socket = dir.join("dux.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("bind the socket");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
            }
            let mut words = request_line.split_whitespace();
            let method = words.next().unwrap_or_default();
            let path = words.next().unwrap_or_default();
            let (status, headers, body) = match path {
                "/api/v1/build" => (200, &[][..], r#"{"version":"v1","process":"p","api":1}"#),
                other => reply(method, other),
            };
            let mut extra = String::new();
            for (name, value) in headers {
                let _ = write!(extra, "{name}: {value}\r\n");
            }
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 {status} X\r\n{extra}content-length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let lock = dux_core::lockfile::SingleInstanceLock::acquire(&dir.join("dux.lock"))
        .expect("this test plays the running dux");
    std::fs::write(
        dir.join("dux.lock"),
        format!(
            "{}\ncontrol-socket={}\n",
            std::process::id(),
            socket.display()
        ),
    )
    .expect("name the socket in dux.lock");
    lock
}

#[test]
fn an_operation_is_shown_and_exits_with_the_code_of_its_outcome() {
    let dir = home("operations-show");
    let _dux = serve_as_dux(&dir, |_, path| match path {
        "/api/v1/operations/op-ok" => (
            200,
            &[],
            r#"{"id":"op-ok","kind":"tab.close","state":"succeeded","message":"Closed the tab.","created":[],"removed":[],"parts":[]}"#,
        ),
        "/api/v1/operations/op-part" => (
            200,
            &[],
            r#"{"id":"op-part","kind":"agent.delete","state":"partial","message":"Deleted web; kept its branch.","created":[],"removed":[],"parts":[]}"#,
        ),
        "/api/v1/operations/op-run" => (
            200,
            &[],
            r#"{"id":"op-run","kind":"agent.delete","state":"running","message":"","created":[],"removed":[],"parts":[]}"#,
        ),
        _ => (
            404,
            &[("x-dux-reason", "unknown"), ("x-dux-subject", "operation")],
            r#"{"error":"unknown_operation"}"#,
        ),
    });
    for (id, code, state) in [
        ("op-ok", 0, "succeeded"),
        ("op-part", 1, "partial"),
        ("op-run", 6, "running"),
    ] {
        let run = dux_in(&dir, &["operations", "show", id], &[]);
        assert_eq!(run.code(), code, "{id}: {}", run.stderr());
        assert!(run.stdout().contains(id), "{id}: {}", run.stdout());
        assert!(run.stdout().contains(state), "{id}: {}", run.stdout());
    }
    let run = dux_in(&dir, &["operations", "show", "op-gone"], &[]);
    assert_eq!(run.code(), 1);
    assert!(run.stderr().contains("op-gone"), "{}", run.stderr());
}

/// The provider set a running dux lists: the ones dux ships, and `mine`, which
/// an agent uses.
static PROVIDERS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let settings = r#"{"command":"x","args":[],"resume_args":[],"resume_wait_timeout_ms":0,
        "install_hint":null,"forward_scroll":false,"web_dragdrop_paste":"bare"}"#;
    let unused = r#"{"is_default":false,"projects":[],"agents":[],"tabs":[]}"#;
    let mut entries: Vec<String> = ["claude", "codex", "opencode", "copilot", "grok", "agy"]
        .iter()
        .map(|name| {
            format!(
                r#"{{"name":"{name}","built_in":true,"settings":{settings},"shipped":{settings},"usage":{unused}}}"#
            )
        })
        .collect();
    entries.push(format!(
        r#"{{"name":"mine","built_in":false,"settings":{settings},"shipped":null,"usage":
        {{"is_default":false,"projects":[],"agents":[{{"id":"a1","name":"feat","running":true}}],"tabs":[]}}}}"#
    ));
    format!(
        r#"{{"default_provider":"claude","version":"v1","providers":[{}],"clis":[]}}"#,
        entries.join(",")
    )
});

#[test]
fn dangerously_ignore_connected_on_a_provider_rename_or_removal_reaches_the_save() {
    let dir = home("provider-force");
    let _dux = serve_as_dux(&dir, |method, path| match (method, path) {
        ("GET", "/api/v1/providers") => (200, &[], PROVIDERS.as_str()),
        ("PUT", "/api/v1/providers?force_connected=true") => {
            (200, &[], r#"{"message":"Went ahead."}"#)
        }
        ("PUT", "/api/v1/providers") => (
            423,
            &[("x-dux-reason", "driven")],
            "Another device is driving agent feat.",
        ),
        _ => (
            404,
            &[("x-dux-reason", "unknown"), ("x-dux-subject", "route")],
            "{}",
        ),
    });
    for change in [&["rename", "mine", "yours"][..], &["rm", "mine"]] {
        let mut args = vec!["providers"];
        args.extend_from_slice(change);
        args.push("--yes");
        let run = dux_in(&dir, &args, &[]);
        assert_eq!(run.code(), 3, "{args:?}: {}", run.stderr());
        assert!(
            run.stderr()
                .starts_with("Another device is driving agent feat.\n"),
            "{args:?}: {}",
            run.stderr()
        );
        args.push("--dangerously-ignore-connected");
        let run = dux_in(&dir, &args, &[]);
        assert_eq!(run.code(), 0, "{args:?}: {}", run.stderr());
        assert_eq!(run.stdout(), "Went ahead.\n", "{args:?}");
    }
}

#[test]
fn a_provider_change_against_a_remote_that_does_not_answer_stops_and_leaves_this_machine_s_file() {
    let dir = home("provider-gone-remote");
    let config = "[providers.mine]\ncommand = \"my-cli\"\n";
    std::fs::write(dir.join("config.toml"), config).expect("write the config");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("find a free port")
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let run = dux_in(&dir, &["remote", "add", "gone", &url], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    for change in [
        &["add", "extra", "--command", "x"][..],
        &["edit", "mine", "--command", "other"],
        &["rename", "mine", "yours"],
        &["rm", "mine"],
        &["set-default", "mine"],
    ] {
        for (selected, env) in [
            (&["--remote", "gone"][..], &[][..]),
            (&[], &[("DUX_REMOTE", "gone")][..]),
        ] {
            let mut args = selected.to_vec();
            args.push("providers");
            args.extend_from_slice(change);
            args.push("--yes");
            let run = dux_in(&dir, &args, env);
            assert_eq!(run.code(), 4, "{args:?} {env:?}: {}", run.stderr());
            assert!(run.stderr().contains("gone"), "{args:?}: {}", run.stderr());
            assert_eq!(
                std::fs::read_to_string(dir.join("config.toml")).expect("read the config"),
                config,
                "{args:?} {env:?}"
            );
            assert!(!dir.join("dux.lock").exists(), "{args:?} {env:?}");
        }
    }
}

/// `DUX_REMOTE` set to a value that is not text stops the command with a
/// sentence naming the variable, rather than falling back to this machine.
#[test]
fn a_remote_variable_that_is_not_text_stops_the_command() {
    use std::os::unix::ffi::OsStrExt;
    let dir = home("remote-not-text");
    let out = Command::new(env!("CARGO_BIN_EXE_dux"))
        .args(["providers", "ls"])
        .env("DUX_HOME", &*dir)
        .env_remove("DUX_REMOTE")
        .env("DUX_REMOTE", std::ffi::OsStr::from_bytes(b"\xff"))
        .stdin(Stdio::null())
        .output()
        .expect("the dux binary runs");
    let code = out.status.code().expect("exited normally");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code, 2, "{stderr}");
    assert!(
        stderr.contains("DUX_REMOTE") && stderr.contains("not valid UTF-8"),
        "{stderr}"
    );
}

/// A flag decides the target, so a `DUX_REMOTE` that is not text stops no
/// command that names where it goes.
#[test]
fn a_remote_variable_that_is_not_text_does_not_stop_a_command_naming_its_target() {
    use std::os::unix::ffi::OsStrExt;
    let dir = home("remote-not-text-flag");
    std::fs::write(
        dir.join("config.toml"),
        "[providers.mine]\ncommand = \"my-cli\"\n",
    )
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("find a free port")
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let added = dux_in(&dir, &["remote", "add", "box", &url], &[]);
    assert_eq!(added.code(), 0, "{}", added.stderr());

    let with_variable = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dux"))
            .args(args)
            .env("DUX_HOME", &*dir)
            .env_remove("DUX_REMOTE")
            .env("DUX_REMOTE", std::ffi::OsStr::from_bytes(b"\xff"))
            .stdin(Stdio::null())
            .output()
            .expect("the dux binary runs")
    };

    let local = with_variable(&["--local", "providers", "ls"]);
    let stderr = String::from_utf8_lossy(&local.stderr);
    assert_eq!(local.status.code(), Some(0), "{stderr}");
    assert!(
        String::from_utf8_lossy(&local.stdout).contains("mine"),
        "--local reads this machine's config.toml: {}",
        String::from_utf8_lossy(&local.stdout)
    );

    let remote = with_variable(&["--remote", "box", "providers", "ls"]);
    let stderr = String::from_utf8_lossy(&remote.stderr);
    assert_ne!(remote.status.code(), Some(2), "{stderr}");
    assert!(!stderr.contains("not valid UTF-8"), "{stderr}");
    assert!(stderr.contains("box"), "{stderr}");
}

/// `dux config` stops on a `DUX_REMOTE` that is not text with one sentence
/// about the variable, and a reset is checked the same way as every other
/// config command until `--local` says this machine's file.
#[test]
fn config_stops_on_a_remote_variable_that_is_not_text_and_checks_a_reset_too() {
    use std::os::unix::ffi::OsStrExt;
    let dir = home("config-remote-not-text");
    let config = "[providers.mine]\ncommand = \"my-cli\"\n";
    std::fs::write(dir.join("config.toml"), config).unwrap();
    let with_variable = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dux"))
            .args(args)
            .env("DUX_HOME", &*dir)
            .env_remove("DUX_REMOTE")
            .env("DUX_REMOTE", std::ffi::OsStr::from_bytes(b"\xff"))
            .stdin(Stdio::null())
            .output()
            .expect("the dux binary runs")
    };

    let path = with_variable(&["config", "path"]);
    let said = String::from_utf8_lossy(&path.stderr).into_owned();
    assert_eq!(path.status.code(), Some(2), "{said}");
    assert!(
        said.contains("DUX_REMOTE") && said.contains("not valid UTF-8"),
        "{said}"
    );
    for file in ["that file", "config.toml"] {
        assert!(!said.contains(file), "names no file: {said}");
    }
    assert!(!said.contains(".."), "ends one sentence: {said}");
    assert!(!said.contains("--local"), "offers no way out: {said}");

    let reset = with_variable(&["config", "reset"]);
    let said = String::from_utf8_lossy(&reset.stderr).into_owned();
    assert_eq!(reset.status.code(), Some(2), "{said}");
    assert!(said.contains("DUX_REMOTE"), "{said}");
    assert!(!said.contains("that file"), "names no file: {said}");
    assert_eq!(
        std::fs::read_to_string(dir.join("config.toml")).expect("the config is still there"),
        config
    );

    let local_reset = with_variable(&["--local", "config", "reset"]);
    assert_eq!(
        local_reset.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&local_reset.stderr)
    );
    assert!(
        !dir.join("config.toml").exists(),
        "dux --local config reset removed this machine's config"
    );

    let local = with_variable(&["--local", "config", "path"]);
    assert_eq!(
        local.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&local.stderr)
    );
    assert!(
        String::from_utf8_lossy(&local.stdout).contains("config.toml"),
        "{}",
        String::from_utf8_lossy(&local.stdout)
    );
}

#[test]
fn a_server_start_on_a_config_it_cannot_use_says_why_and_exits_one() {
    let dir = home("server-unloadable");
    std::fs::write(dir.join("config.toml"), "[server\n").unwrap();
    let run = dux_in(&dir, &["server"], &[]);
    assert_eq!((run.code(), run.stdout().as_str()), (1, ""));
    assert_eq!(
        run.stderr(),
        format!(
            "error: dux server cannot start: {}/config.toml is not valid TOML, so dux cannot \
             read [server.auth] and cannot tell whether a password protects the web UI. Fix it \
             at line 1, column 8: unclosed table, expected `]`, then start dux or reload the \
             config again.\n",
            dir.display()
        )
    );

    let dir = home("server-log-path");
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "[logging]\npath = \"{}\"\n",
            dir.join("config.toml").display()
        ),
    )
    .unwrap();
    let run = dux_in(&dir, &["server"], &[]);
    assert_eq!((run.code(), run.stdout().as_str()), (1, ""));
    assert_eq!(
        run.stderr(),
        "error: dux server cannot start: the terminal UI and dux server will not start with \
         this file: [logging] path points at config.toml, a file dux keeps for itself, so the log \
         would be written into it. Give the log a file of its own.\n"
    );
}

/// What the remote answers one request with: a status, headers and a body.
type RemoteReply = (u16, &'static [(&'static str, &'static str)], &'static str);

/// Answer each HTTP request on a loopback port from `reply`, with the answer
/// headers it names, as a remote dux would. Returns the port.
fn serve_as_remote(reply: fn(&str) -> RemoteReply) -> u16 {
    use std::fmt::Write as _;
    use std::io::{BufRead, BufReader, Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
    let port = listener.local_addr().expect("the bound port").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let mut reader = BufReader::new(stream);
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut length = 0;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            let path = request_line.split_whitespace().nth(1).unwrap_or_default();
            let (status, headers, body) = reply(path);
            let mut answer = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                let _ = write!(answer, "{name}: {value}\r\n");
            }
            answer.push_str("\r\n");
            answer.push_str(body);
            let _ = write!(reader.get_mut(), "{answer}");
        }
    });
    port
}

#[test]
fn a_sign_in_over_plain_http_warns_first_and_a_previous_one_it_could_not_end_is_named() {
    let port = serve_as_remote(|path| match path {
        "/api/v1/auth/status" => (
            200,
            &[],
            r#"{"password_set":true,"required_here":true,"signed_in":false}"#,
        ),
        "/api/v1/auth/cli-login" => (200, &[], r#"{"token":"T0K","expires_at":null}"#),
        "/api/v1/auth/cli-logout" => (500, &[], r#"{"message":"the session store is busy"}"#),
        _ => (404, &[], "{}"),
    });
    let dir = home("remote-login");
    let url = format!("http://127.0.0.1:{port}");
    let run = dux_in(&dir, &["remote", "add", "box", &url, "--insecure"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());

    let run = dux_in(&dir, &["remote", "login", "box", "--stdin"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        "warning: box is reached over plain HTTP, so this password crosses the network \
         unencrypted\n"
    );
    assert_eq!(run.stdout(), "Signed in to box.\n");

    let run = dux_in(&dir, &["remote", "login", "box", "--stdin"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        format!(
            "warning: box is reached over plain HTTP, so this password crosses the network \
             unencrypted\nSigned in again, but could not tell box (http://127.0.0.1:{port}) to \
             end the previous sign-in: it answered with HTTP status 500. It said: \"the session \
             store is busy\". The previous sign-in ends on its own once unused for [server.auth] \
             cli_token_idle_days.\n"
        )
    );
    let stderr = run.stderr();
    let second_line = stderr.lines().nth(1).expect("second line");
    assert_eq!(second_line.matches("box").count(), 1, "{second_line}");
    assert!(!second_line.contains("It ends on its own"), "{second_line}");
    assert_eq!(run.stdout(), "Signed in to box.\n");
}

#[test]
fn a_sign_in_the_remote_already_ended_is_told_apart_from_one_it_ends_now() {
    let ended = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (204, &[], ""),
        _ => (404, &[], "{}"),
    });
    let already = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (
            401,
            &[(dux_core::answer::REASON_HEADER, "auth-required")],
            r#"{"error":"auth_required"}"#,
        ),
        _ => (404, &[], "{}"),
    });
    let dir = home("remote-logout");
    std::fs::write(
        dir.join("remotes.toml"),
        format!(
            "[remotes.ended]\nurl = \"http://127.0.0.1:{ended}\"\ntoken = \"T0K\"\n\n\
             [remotes.already]\nurl = \"http://127.0.0.1:{already}\"\ntoken = \"GONE\"\n"
        ),
    )
    .expect("write the saved remotes");

    let run = dux_in(&dir, &["remote", "logout", "ended"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "Signed out of ended.\n");

    let run = dux_in(&dir, &["remote", "logout", "already"], &[]);
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        run.stdout(),
        "The sign-in to already had already ended there, and was forgotten here.\n"
    );

    let saved = dux_core::client::remotes::Remotes::load(&dir).expect("reload saved remotes");
    assert_eq!(
        saved.get("ended").expect("ended remote still saved").token,
        None
    );
    assert_eq!(
        saved
            .get("already")
            .expect("already remote still saved")
            .token,
        None
    );
}

#[test]
fn remote_logout_quotes_gate_refusals_without_double_full_stops() {
    let broken = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (
            503,
            &[(dux_core::answer::REASON_HEADER, "auth-config-invalid")],
            r#"{"error":"auth_config_invalid","detail":"bad hash"}"#,
        ),
        _ => (404, &[], "{}"),
    });
    let banned = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (
            403,
            &[(dux_core::answer::REASON_HEADER, "blocked")],
            r#"{"error":"blocked"}"#,
        ),
        _ => (404, &[], "{}"),
    });
    let limited = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (
            429,
            &[
                (dux_core::answer::REASON_HEADER, "rate-limited"),
                ("retry-after", "7"),
            ],
            r#"{"error":"rate_limited","retry_after_seconds":7,"message":"Too many sign-in attempts from this address right now. Try again in 7 seconds."}"#,
        ),
        _ => (404, &[], "{}"),
    });
    let plain = serve_as_remote(|path| match path {
        "/api/v1/auth/cli-logout" => (500, &[], r#"{"message":"the session store is busy"}"#),
        _ => (404, &[], "{}"),
    });
    let dir = home("remote-logout-refused");
    std::fs::write(
        dir.join("remotes.toml"),
        format!(
            "[remotes.broken]\nurl = \"http://127.0.0.1:{broken}\"\ntoken = \"T1\"\n\n\
             [remotes.banned]\nurl = \"http://127.0.0.1:{banned}\"\ntoken = \"T2\"\n\n\
             [remotes.limited]\nurl = \"http://127.0.0.1:{limited}\"\ntoken = \"T3\"\n\n\
             [remotes.plain]\nurl = \"http://127.0.0.1:{plain}\"\ntoken = \"T4\"\n"
        ),
    )
    .expect("write the saved remotes");

    let plain_stderr = format!(
        "Forgot the sign-in here, but could not tell plain (http://127.0.0.1:{plain}) to end that \
         sign-in: it answered with HTTP status 500. It said: \"the session store is busy\". That \
         sign-in ends on its own once unused for [server.auth] cli_token_idle_days.\n"
    );
    for (name, want_code, want_stderr) in [
        (
            "broken",
            1,
            "Forgot the sign-in here, but could not tell broken to end that sign-in: Sign-in is \
             misconfigured on the server: bad hash. Fix [server.auth] in config.toml and reload. \
             That sign-in ends on its own once unused for [server.auth] cli_token_idle_days.\n",
        ),
        (
            "banned",
            1,
            "Forgot the sign-in here, but could not tell banned to end that sign-in: dux refuses \
             requests from this address. Remove it from [server.auth] blocked_addresses in \
             config.toml and reload. That sign-in ends on its own once unused for [server.auth] \
             cli_token_idle_days.\n",
        ),
        (
            "limited",
            3,
            "Forgot the sign-in here, but could not tell limited to end that sign-in: Too many \
             sign-in attempts from this address right now. Try again in 7 seconds. That sign-in \
             ends on its own once unused for [server.auth] cli_token_idle_days.\n",
        ),
        ("plain", 1, plain_stderr.as_str()),
    ] {
        let run = dux_in(&dir, &["remote", "logout", name], &[]);
        assert_eq!(run.code(), want_code, "{name}: {}", run.stderr());
        assert_eq!(run.stdout(), "", "{name}");
        assert!(!run.stderr().contains(".."), "{name}: {}", run.stderr());
        assert_eq!(
            run.stderr().matches(name).count(),
            1,
            "{name}: {}",
            run.stderr()
        );
        assert!(
            !run.stderr().contains("It ends on its own"),
            "{name}: {}",
            run.stderr()
        );
        assert_eq!(run.stderr(), want_stderr, "{name}");
    }

    let saved = dux_core::client::remotes::Remotes::load(&dir).expect("reload saved remotes");
    for name in ["broken", "banned", "limited", "plain"] {
        assert_eq!(
            saved.get(name).expect("remote still saved").token,
            None,
            "{name} sign-in should be forgotten locally"
        );
    }
}

#[test]
fn remote_logout_with_unknown_outcome_does_not_first_say_it_failed() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind dropper");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::Read as _;
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            // Drop without replying after receiving the POST so the client sees Unknown.
            drop(stream);
        }
    });
    let dir = home("remote-logout-unknown");
    std::fs::write(
        dir.join("remotes.toml"),
        format!("[remotes.work]\nurl = \"http://127.0.0.1:{port}\"\ntoken = \"T1\"\n"),
    )
    .expect("write remotes");

    let run = dux_in(&dir, &["remote", "logout", "work"], &[]);
    assert_eq!(run.code(), 6, "{}", run.stderr());
    assert!(
        !run.stderr().contains("could not tell"),
        "unknown sign-out must not first say it failed: {}",
        run.stderr()
    );
    assert!(
        run.stderr().contains("could not confirm whether"),
        "unknown sign-out must say it could not confirm: {}",
        run.stderr()
    );
}
