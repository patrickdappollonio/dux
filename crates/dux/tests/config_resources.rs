//! `dux macros`, `providers`, `keys`, `themes` and `env` against a real dux:
//! one served in this process on a temporary config folder, reached by the
//! built binary over the control socket and, as a saved remote, over HTTP.
//! Then the same binary with no dux running, editing the file itself.
//!
//! A test binary of its own, because the dux it starts runs until this
//! process ends.

mod support;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use support::{dux, serve};

/// The `PATH` this test process started with, before it points every program
/// the serve might run at nothing.
static SHELL_PATH: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();

fn append(path: &Path, text: &str) {
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open the file to append to")
        .write_all(text.as_bytes())
        .expect("append to the file");
}

/// A `dux … logs -f` that keeps running: its stdout lines arrive on a
/// channel as it prints them.
struct Follower {
    child: std::process::Child,
    lines: std::sync::mpsc::Receiver<String>,
}

impl Follower {
    fn start(home: &Path, args: &[&str]) -> Self {
        use std::io::BufRead;
        let mut child = Command::new(env!("CARGO_BIN_EXE_dux"))
            .args(args)
            .env("DUX_HOME", home)
            .env_remove("DUX_REMOTE")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("the dux binary runs");
        let stdout = child.stdout.take().expect("the follow's stdout is piped");
        let (sender, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Self { child, lines }
    }

    /// Read lines until `want` is printed, failing after ten seconds.
    fn wait_for(&mut self, want: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) if line.contains(want) => return,
                Ok(_) => {}
                Err(
                    std::sync::mpsc::RecvTimeoutError::Timeout
                    | std::sync::mpsc::RecvTimeoutError::Disconnected,
                ) => panic!("{want:?} was never printed"),
            }
        }
    }

    /// Press Ctrl-C on it and answer the signal that ended it.
    fn interrupt(&mut self) -> Option<i32> {
        use std::os::unix::process::ExitStatusExt;
        let pid = self.child.id().to_string();
        let sent = Command::new("kill")
            .args(["-INT", &pid])
            .env(
                "PATH",
                SHELL_PATH.get().expect("the test kept its shell's PATH"),
            )
            .status()
            .expect("kill runs");
        assert!(sent.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().expect("ask whether the follow ended") {
                return status.signal();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("the follow did not end on Ctrl-C");
    }
}

/// An empty, owner-only config folder.
fn home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dux-cfgres-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("make the config folder");
    std::fs::set_permissions(
        &dir,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
    )
    .expect("make the config folder owner-only");
    dir
}

const CONFIG: &str = "# kept by hand\n[macros]\n# says hi\nhi = { text = \"hello\", surface = \"agent\" }\n\n[ui]\ngithub_integration = false\n\n[server]\ntailscale = \"no\"\naccess_log = false\n";

#[test]
fn config_file_resources_through_a_running_dux_and_with_none() {
    let scratch = support::scratch_home("cfgres", "running");
    let root = scratch.path().to_path_buf();
    std::fs::write(root.join("config.toml"), CONFIG).unwrap();
    std::fs::create_dir_all(root.join("themes")).unwrap();
    std::fs::write(root.join("themes/alpha.toml"), "").unwrap();
    // `kill` is found on the path the shell gave, which is replaced next.
    SHELL_PATH
        .set(std::env::var_os("PATH").unwrap_or_default())
        .unwrap();
    // Nothing the serve might run (gh, tailscale, git) is the developer's own.
    // SAFETY: this binary runs this one test, and the serve that reads the
    // environment starts after this; libtest's own thread only waits for the
    // test.
    unsafe { std::env::set_var("PATH", root.join("no-tools")) };
    let serving = serve(&root);
    let port = serving.port;
    let run = dux(
        &root,
        &["remote", "add", "here", &format!("http://127.0.0.1:{port}")],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());

    macros_and_env_through_the_running_dux(&root);
    listings_match_here_and_through_the_remote(&root);
    nobody_is_connected(&root);
    the_server_log_tailed_and_followed(&root);
    providers_through_the_running_dux(&root);
    with_no_dux_running_the_file_is_edited();
    providers_with_no_dux_running();

    serving.stop();
}

/// A macro saved with dux running is in the running dux at once, which
/// the remote's API answers from, and in the file, comments kept.
fn macros_and_env_through_the_running_dux(root: &Path) {
    let run = dux(
        root,
        &[
            "macros",
            "add",
            "greet",
            "hello there",
            "--surface",
            "both",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(run.stdout().contains("greet"), "{}", run.stdout());
    let run = dux(root, &["--remote", "here", "macros", "ls"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        run.stdout(),
        "NAME    SURFACE   TEXT\nhi      agent     hello\ngreet   both      hello there\n"
    );
    let file = std::fs::read_to_string(root.join("config.toml")).expect("read the config");
    assert!(
        file.contains(
            "# kept by hand\n[macros]\n# says hi\nhi = { text = \"hello\", surface = \"agent\" }\n\
             greet = { text = \"hello there\", surface = \"both\" }\n"
        ),
        "{file}"
    );

    // Removing one that is not there is the running dux's refusal.
    let run = dux(root, &["macros", "rm", "nope", "--yes"], "");
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert!(run.stderr().contains("nope"), "{}", run.stderr());

    // A value goes in through standard input and is never printed back.
    let run = dux(
        root,
        &["env", "set", "API_TOKEN", "--stdin", "--yes"],
        "zzsecret\n",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(!run.stdout().contains("zzsecret"), "{}", run.stdout());
    let run = dux(root, &["--remote", "here", "env", "ls"], "");
    assert_eq!(run.stdout(), "NAME\nAPI_TOKEN\n");
    let run = dux(root, &["--remote", "here", "env", "ls", "--show"], "");
    assert_eq!(run.stdout(), "NAME        VALUE\nAPI_TOKEN   zzsecret\n");
}

/// The themes are the picker's, in its order, here and through the remote.
fn listings_match_here_and_through_the_remote(root: &Path) {
    let here = dux(root, &["themes", "ls", "-q"], "");
    assert_eq!(here.code(), 0, "{}", here.stderr());
    assert!(
        here.stdout().starts_with("dux_dark\nalpha\nayu_dark\n"),
        "{}",
        here.stdout()
    );
    let remote = dux(root, &["--remote", "here", "themes", "ls", "-q"], "");
    assert_eq!(remote.code(), 0, "{}", remote.stderr());
    assert_eq!(remote.stdout(), here.stdout());

    for listing in [&["keys", "ls", "-q"][..], &["providers", "ls", "-q"][..]] {
        let here = dux(root, listing, "");
        let mut through = vec!["--remote", "here"];
        through.extend_from_slice(listing);
        let remote = dux(root, &through, "");
        assert_eq!(here.code(), 0, "{listing:?}: {}", here.stderr());
        assert_eq!(remote.code(), 0, "{listing:?}: {}", remote.stderr());
        assert!(!here.stdout().is_empty(), "{listing:?}");
        assert_eq!(remote.stdout(), here.stdout(), "{listing:?}");
    }
}

/// Nobody is connected to this dux, over the socket or the remote.
fn nobody_is_connected(root: &Path) {
    for through in [&[][..], &["--remote", "here"][..]] {
        let with = |rest: &[&str]| {
            let mut args = through.to_vec();
            args.extend_from_slice(rest);
            dux(root, &args, "")
        };
        let run = with(&["server", "connections", "ls"]);
        assert_eq!(run.code(), 0, "{through:?}: {}", run.stderr());
        assert_eq!(
            run.stdout(),
            "CONNECTION   BROWSER   DEVICE   ADDRESS   SINCE   ATTACHED\n"
        );
        assert_eq!(with(&["server", "connections", "ls", "-q"]).stdout(), "");
        assert_eq!(
            with(&["server", "connections", "list", "--format", "json"]).stdout(),
            "[]\n"
        );
    }
}

/// The server log, a tail and a follow, over the socket and the remote.
fn the_server_log_tailed_and_followed(root: &Path) {
    for (turn, through) in [&[][..], &["--remote", "here"][..]].into_iter().enumerate() {
        let (first, last, live) = (
            format!("tail {turn} first"),
            format!("tail {turn} last"),
            format!("written while following {turn}"),
        );
        append(&root.join("server.log"), &format!("{first}\n{last}\n"));
        let mut args = through.to_vec();
        args.extend_from_slice(&["server", "logs", "--lines", "2"]);
        let run = dux(root, &args, "");
        assert_eq!(run.code(), 0, "{through:?}: {}", run.stderr());
        assert_eq!(run.stdout(), format!("{first}\n{last}\n"), "{through:?}");

        let mut args = through.to_vec();
        args.extend_from_slice(&["server", "logs", "-f", "--lines", "1"]);
        let mut follower = Follower::start(root, &args);
        follower.wait_for(&last);
        append(&root.join("server.log"), &format!("{live}\n"));
        follower.wait_for(&live);
        assert_eq!(
            follower.interrupt(),
            Some(2),
            "{through:?}: Ctrl-C ends the follow"
        );
    }
}

/// With no dux running the command edits the file, comments kept.
fn with_no_dux_running_the_file_is_edited() {
    let stopped = home("stopped");
    std::fs::write(stopped.join("config.toml"), CONFIG).expect("write the config");
    let run = dux(&stopped, &["macros", "add", "bye", "see you", "--yes"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().contains("applies the next time dux starts"),
        "{}",
        run.stdout()
    );
    assert_eq!(
        std::fs::read_to_string(stopped.join("config.toml")).expect("read the config"),
        CONFIG.replace(
            "surface = \"agent\" }\n",
            "surface = \"agent\" }\nbye = { text = \"see you\", surface = \"agent\" }\n"
        )
    );
    let run = dux(&stopped, &["macros", "ls", "-q"], "");
    assert_eq!(run.stdout(), "hi\nbye\n");
    assert!(!stopped.join("sessions.sqlite3").exists());

    // A macro whose name is not shown has no id to print, so -q leaves it out
    // and says how many it left out.
    let mut text = std::fs::read_to_string(stopped.join("config.toml")).expect("read the config");
    text = text.replace(
        "bye = {",
        "\"not shown here\" = { text = \"x\", surface = \"agent\" }\nbye = {",
    );
    std::fs::write(stopped.join("config.toml"), text).expect("write the config");
    let run = dux(&stopped, &["macros", "ls", "-q"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "hi\nbye\n");
    assert!(run.stderr().contains('1'), "{}", run.stderr());
    assert!(!run.stderr().contains("not shown here"), "{}", run.stderr());

    let _ = std::fs::remove_dir_all(&stopped);
}

/// The `[providers.<name>]` section of `file`, up to the next section.
fn provider_section<'a>(file: &'a str, name: &str) -> &'a str {
    let header = format!("[providers.{name}]\n");
    let start = file
        .find(&header)
        .unwrap_or_else(|| panic!("no {header:?} in:\n{file}"));
    let rest = &file[start + header.len()..];
    &rest[..rest.find("\n[").map_or(rest.len(), |end| end + 1)]
}

/// Every provider command through the running dux: each prints the dux's own
/// sentence, the file follows, and a refusal is the dux's own with its exit code.
fn providers_through_the_running_dux(root: &Path) {
    let run = dux(
        root,
        &[
            "providers",
            "add",
            "mine",
            "--command",
            "my-cli",
            "--arg",
            "--fast",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "Saved provider settings.\n");
    let file = std::fs::read_to_string(root.join("config.toml")).expect("read the config");
    let section = provider_section(&file, "mine");
    assert!(section.contains("command = \"my-cli\"\n"), "{section}");
    assert!(section.contains("args = [\"--fast\"]\n"), "{section}");

    let run = dux(
        root,
        &["providers", "add", "mine", "--command", "x", "--yes"],
        "",
    );
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert!(run.stderr().contains("already"), "{}", run.stderr());

    // A change is asked about first; with no terminal to ask on, nothing changes.
    let run = dux(
        root,
        &["providers", "edit", "mine", "--command", "other"],
        "",
    );
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert!(run.stderr().contains("mine"), "{}", run.stderr());

    // An edit with no setting is a usage error.
    let run = dux(root, &["providers", "edit", "mine", "--yes"], "");
    assert_eq!(run.code(), 2, "{}", run.stderr());

    // Settings not named stay as they are.
    let run = dux(
        root,
        &[
            "providers",
            "edit",
            "mine",
            "--install-hint",
            "brew install my-cli",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let file = std::fs::read_to_string(root.join("config.toml")).expect("read the config");
    let section = provider_section(&file, "mine");
    assert!(section.contains("args = [\"--fast\"]\n"), "{section}");
    assert!(
        section.contains("install_hint = \"brew install my-cli\"\n"),
        "{section}"
    );

    a_built_in_provider_edited_and_put_back(root);

    let run = dux(root, &["providers", "set-default", "mine", "--yes"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let run = dux(root, &["config", "get", "defaults.provider"], "");
    assert_eq!(run.stdout(), "mine\n", "{}", run.stderr());

    // Removing the default for new agents needs the one that takes its place.
    let run = dux(root, &["providers", "rm", "mine", "--yes"], "");
    assert_eq!(run.code(), 2, "{}", run.stderr());
    assert!(run.stderr().contains("--default"), "{}", run.stderr());

    let run = dux(root, &["providers", "rename", "mine", "yours", "--yes"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "Renamed mine to yours.\n");
    let run = dux(root, &["config", "get", "defaults.provider"], "");
    assert_eq!(run.stdout(), "yours\n", "{}", run.stderr());

    let run = dux(
        root,
        &["providers", "rm", "yours", "--default", "claude", "--yes"],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        run.stdout(),
        "Removed yours and moved the default for new agents to claude.\n"
    );

    // The running dux's own refusal, word for word.
    let run = dux(root, &["providers", "rm", "codex", "--yes"], "");
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        "Built-in provider \"codex\" cannot be removed. Keep \"codex\" in the list; you can edit \
         its settings or put back its shipped values.\n"
    );
}

/// With no dux running, the same commands edit the file under the same rules,
/// keeping its comments, and never open the session database.
fn providers_with_no_dux_running() {
    let stopped = home("stopped-providers");
    let config = format!(
        "{CONFIG}\n# my own tool\n[providers.mine]\n# what it runs\ncommand = \"my-cli\"\n\
         note = \"added by hand\"\n\n[[projects]]\nid = \"p1\"\npath = \"{}\"\nname = \"web\"\n\
         default_provider = \"mine\"\n",
        stopped.join("web").display()
    );
    std::fs::write(stopped.join("config.toml"), &config).expect("write the config");

    // The question names the project that uses it, and says what it cannot know.
    let run = dux(&stopped, &["providers", "rm", "mine"], "");
    assert_eq!(run.code(), 3, "{}", run.stderr());
    assert!(run.stderr().contains("project web"), "{}", run.stderr());
    assert!(
        run.stderr().contains("session database"),
        "{}",
        run.stderr()
    );
    assert!(
        run.stderr().contains("or does not list at all"),
        "{}",
        run.stderr()
    );

    let run = dux(
        &stopped,
        &["providers", "rename", "mine", "yours", "--yes"],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().starts_with("Renamed mine to yours.\n"),
        "{}",
        run.stdout()
    );
    assert!(
        run.stdout().contains("applies the next time dux starts"),
        "{}",
        run.stdout()
    );
    // Only the renamed section, written whole under its new name as a running
    // dux writes it, and the project that used it change.
    assert_eq!(
        std::fs::read_to_string(stopped.join("config.toml")).expect("read the config"),
        config
            .replace("[providers.mine]", "[providers.yours]")
            .replace("by hand\"\n", "by hand\"\nargs = []\n")
            .replace(
                "default_provider = \"mine\"",
                "default_provider = \"yours\""
            )
    );

    // The same refusal a running dux gives, word for word.
    let run = dux(&stopped, &["providers", "rm", "codex", "--yes"], "");
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        "Built-in provider \"codex\" cannot be removed. Keep \"codex\" in the list; you can edit \
         its settings or put back its shipped values.\n"
    );
    let run = dux(
        &stopped,
        &["providers", "edit", "yours", "--command", " ", "--yes"],
        "",
    );
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        "Provider \"yours\" has no command. Enter the program to run for it and try again.\n"
    );

    let run = dux(
        &stopped,
        &["providers", "rm", "yours", "--default", "claude", "--yes"],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout()
            .starts_with("Removed yours and moved 1 project \"web\" to claude.\n"),
        "{}",
        run.stdout()
    );
    let file = std::fs::read_to_string(stopped.join("config.toml")).expect("read the config");
    assert!(!file.contains("[providers.yours]"), "{file}");
    assert!(file.contains("default_provider = \"claude\""), "{file}");
    assert!(!stopped.join("sessions.sqlite3").exists());

    add_edit_and_set_default_with_no_dux_running(&stopped);

    let _ = std::fs::remove_dir_all(&stopped);
}

/// With no dux running, add, edit and set-default write only what they change,
/// and a change that changes nothing says so and leaves the file as it was.
fn add_edit_and_set_default_with_no_dux_running(stopped: &Path) {
    let read = || std::fs::read_to_string(stopped.join("config.toml")).expect("read the config");
    let before = read();
    let run = dux(
        stopped,
        &[
            "providers",
            "add",
            "extra",
            "--command",
            "extra-cli",
            "--arg",
            "--fast",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout()
            .starts_with("Saved provider settings.\nSaved in "),
        "{}",
        run.stdout()
    );
    let added = read();
    assert_eq!(
        added,
        format!(
            "{before}\n[providers]\n\n[providers.extra]\ncommand = \"extra-cli\"\nargs = [\"--fast\"]\n"
        )
    );

    let run = dux(
        stopped,
        &[
            "providers",
            "edit",
            "extra",
            "--install-hint",
            "brew install extra",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(
        read(),
        format!("{added}install_hint = \"brew install extra\"\n")
    );

    let run = dux(stopped, &["providers", "set-default", "extra", "--yes"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert!(
        run.stdout().starts_with("Saved provider settings.\n"),
        "{}",
        run.stdout()
    );
    let run = dux(stopped, &["config", "get", "defaults.provider"], "");
    assert_eq!(run.stdout(), "extra\n", "{}", run.stderr());

    let set = read();
    let run = dux(stopped, &["providers", "set-default", "extra", "--yes"], "");
    assert_eq!(run.code(), 0, "{}", run.stderr());
    assert_eq!(run.stdout(), "Provider settings unchanged.\n");
    assert_eq!(read(), set);
}

/// A built-in provider is edited, then put back to what dux ships.
fn a_built_in_provider_edited_and_put_back(root: &Path) {
    let run = dux(
        root,
        &[
            "providers",
            "edit",
            "codex",
            "--command",
            "codex-beta",
            "--yes",
        ],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let file = std::fs::read_to_string(root.join("config.toml")).expect("read the config");
    assert!(provider_section(&file, "codex").contains("command = \"codex-beta\"\n"));
    let run = dux(
        root,
        &["providers", "edit", "codex", "--restore-shipped", "--yes"],
        "",
    );
    assert_eq!(run.code(), 0, "{}", run.stderr());
    let file = std::fs::read_to_string(root.join("config.toml")).expect("read the config");
    assert!(provider_section(&file, "codex").contains("command = \"codex\"\n"));
}
