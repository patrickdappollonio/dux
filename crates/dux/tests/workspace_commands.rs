//! `dux projects`, `agents`, `agents tabs`, `projects worktrees` and
//! `terminals` against a real dux: one served in this process on a temporary
//! config folder, with a git repository for a project, reached by the built
//! binary over the control socket.
//!
//! Nothing it runs is the developer's own: the provider is `cat`, `gh` is a
//! stand-in that knows one pull request, and the repository's GitHub remote
//! is reached through a stand-in ssh that serves a local repository.

mod support;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use support::{Run, dux, serve};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = dux_core::test_git::fixture_git()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn executable(path: &Path, text: &str) {
    std::fs::write(path, text).expect("write the stand-in");
    std::fs::set_permissions(
        path,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .expect("make the stand-in executable");
}

/// GET `path` from the dux serving on `port`, as a browser on this machine
/// would, and read its JSON.
fn get(port: u16, path: &str) -> serde_json::Value {
    use std::io::{Read, Write};
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).expect("reach the dux over HTTP");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("send the request");
    let mut reply = String::new();
    stream.read_to_string(&mut reply).expect("read the reply");
    let (head, body) = reply.split_once("\r\n\r\n").expect("a reply");
    assert!(head.starts_with("HTTP/1.1 200"), "{path}: {head}");
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{path}: {e}: {body}"))
}

/// Open a browser's terminal socket on `tab` of `agent`, the way the web UI
/// attaches to it, and keep it open for as long as the stream lives. It sends
/// nothing, so it never claims the row and shows the take-over card.
fn watch_tab(port: u16, agent: &str, tab: &str) -> std::net::TcpStream {
    use std::io::{BufRead, BufReader, Write};
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).expect("reach the dux over HTTP");
    write!(
        stream,
        "GET /ws/sessions/{agent}/tabs/{tab}/pty HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Origin: http://127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    )
    .expect("send the upgrade");
    let mut status = String::new();
    BufReader::new(stream.try_clone().expect("a second handle on the socket"))
        .read_line(&mut status)
        .expect("read the upgrade's answer");
    assert!(status.starts_with("HTTP/1.1 101"), "{status}");
    // The socket registers its attachment after its handshake: wait until
    // the agent counts it as a remote viewer.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let agents = get(port, "/api/v1/sessions");
        let viewers = agents
            .as_array()
            .expect("the sessions are a list")
            .iter()
            .find(|a| a["id"] == agent)
            .map(|a| a["remote_viewers"].clone());
        if viewers == Some(serde_json::json!(1)) {
            return stream;
        }
        assert!(Instant::now() < deadline, "the watcher never attached");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Send `text` as one masked WebSocket text frame, the way a browser sends it.
fn send_text_frame(stream: &mut std::net::TcpStream, text: &str) {
    use std::io::Write;
    let length = u8::try_from(text.len())
        .ok()
        .filter(|length| *length < 126)
        .expect("a frame short enough for the one-byte length");
    // A zero mask leaves the payload as it is.
    let mut frame = vec![0x81, 0x80 | length, 0, 0, 0, 0];
    frame.extend_from_slice(text.as_bytes());
    stream.write_all(&frame).expect("send the frame");
}

/// Take the row over through `stream`, a browser's terminal socket from
/// [`watch_tab`], wait until the server lists it driving, say its page is
/// looked at and wait for the answer, then lose the socket without closing it
/// and wait until the server has seen it go: the browser is in the way of a
/// change to the row for the presence grace.
fn lose_while_driving(port: u16, mut stream: std::net::TcpStream) {
    use std::io::Read;
    let attachments = |driving: bool| -> usize {
        get(port, "/api/v1/server/connections")
            .as_array()
            .expect("the connections are a list")
            .iter()
            .filter(|connection| !driving || connection["driving"] == true)
            .map(|connection| connection["attachments"].as_array().map_or(0, Vec::len))
            .sum()
    };
    let wait = |what: &str, done: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    send_text_frame(&mut stream, r#"{"rows":24,"cols":80,"takeover":true}"#);
    wait("the browser never drove", &|| attachments(true) > 0);
    send_text_frame(&mut stream, r#"{"beat":1,"viewed":true}"#);
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("bound the read");
    let mut heard = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !String::from_utf8_lossy(&heard).contains(r#"{"event":"beat","n":1}"#) {
        let read = stream.read(&mut chunk).expect("the beat is answered");
        assert!(read > 0, "the socket ended before the beat was answered");
        heard.extend_from_slice(&chunk[..read]);
    }
    drop(stream);
    wait("the browser's socket is still attached", &|| {
        attachments(false) == 0
    });
}

/// The last line `run` printed: the id a create prints after its sentence.
fn last_line(run: &Run) -> String {
    run.stdout().lines().last().unwrap_or_default().to_string()
}

fn ok(run: Run) -> Run {
    assert_eq!(run.code(), 0, "{}{}", run.stdout(), run.stderr());
    run
}

#[test]
fn projects_agents_tabs_worktrees_and_terminals_through_a_running_dux() {
    let scratch = support::scratch_home("wscmd", "running");
    let root = scratch.path().to_path_buf();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    isolate_from_the_developer(&root, &bin);
    stand_ins(&root, &bin);
    let repo = repository(&root, "hello");

    std::fs::write(
        root.join("config.toml"),
        "[providers.claude]\ncommand = \"cat\"\nargs = []\n\n\
         [providers.codex]\ncommand = \"cat\"\nargs = []\n\n[server]\ntailscale = \"no\"\n",
    )
    .unwrap();
    let serving = serve(&root);
    let port = serving.port;

    let (project, agent) = a_project_and_an_agent_in_it(&root, &repo);
    project_settings_through_the_command_line(&root);
    project_environment_through_the_command_line(&root, port);
    agent_settings_and_rename_through_the_command_line(&root);
    repairs_through_the_command_line(&root, port, &repo, &agent);
    the_agents_tabs(&root, port, &agent);
    a_project_terminal(&root);
    worktrees_no_agent_has_removed(&root, &repo);
    a_left_over_folder_listed_and_deleted(&root, &repo);
    the_worktrees_then_the_delete(&root, port, &repo, &project, &agent);
    agents_from_pull_requests(&root, port);
    two_projects_on_one_repository_are_refused(&root);

    serving.stop();
}

/// Point git, the home folder and every program the serve runs at this test's
/// own: its git identity, its stand-in ssh first on the path.
fn isolate_from_the_developer(root: &Path, bin: &Path) {
    let path = std::env::var("PATH").unwrap_or_default();
    for (name, value) in [
        // The config folder is home, so dux shortens its worktrees to `~/`
        // wherever it shows a label.
        ("HOME", root.as_os_str().to_owned()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ("GIT_AUTHOR_NAME", "dux".into()),
        ("GIT_AUTHOR_EMAIL", "dux@example.com".into()),
        ("GIT_COMMITTER_NAME", "dux".into()),
        ("GIT_COMMITTER_EMAIL", "dux@example.com".into()),
        ("GIT_SSH_COMMAND", bin.join("ssh").into_os_string()),
        ("GIT_SSH_VARIANT", "simple".into()),
        ("PATH", format!("{}:{path}", bin.display()).into()),
    ] {
        // SAFETY: this binary runs this one test, and the serve that reads
        // the environment starts after this; libtest's own thread only
        // waits for the test.
        unsafe { std::env::set_var(name, value) };
    }
}

/// The pull requests' origins, served by the stand-in ssh, and the stand-in
/// gh that knows them.
fn stand_ins(root: &Path, bin: &Path) {
    let origin = root.join("origin");
    std::fs::create_dir_all(&origin).expect("make the origin");
    git(&origin, &["init", "-q", "-b", "main"]);
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&origin, &["update-ref", "refs/pull/42/head", "HEAD"]);
    // A second repository, which no project has, with its own pull request.
    let other = root.join("other-origin");
    std::fs::create_dir_all(&other).expect("make the other origin");
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&other, &["update-ref", "refs/pull/5/head", "HEAD"]);
    executable(
        &bin.join("ssh"),
        &format!(
            "#!/bin/sh\ncase \"$*\" in\n  *octo/other*) exec git upload-pack '{}' ;;\n  \
             *) exec git upload-pack '{}' ;;\nesac\n",
            other.display(),
            origin.display()
        ),
    );
    executable(
        &bin.join("gh"),
        "#!/bin/sh\ncase \"$*\" in\n  \
         'auth status --active --json hosts') printf '%s' \
         '{\"hosts\":{\"github.com\":[{\"state\":\"success\",\"active\":true,\"host\":\"github.com\",\"gitProtocol\":\"ssh\"}]}}' ;;\n  \
         'pr view 5 '*) printf '%s' \
         '{\"number\":5,\"title\":\"Other\",\"state\":\"OPEN\",\"headRefName\":\"feature/other-5\"}' ;;\n  \
         'repo view '*) printf '%s' '{\"defaultBranchRef\":{\"name\":\"main\"}}' ;;\n  \
         'pr view 42 '*) printf '%s' \
         '{\"number\":42,\"title\":\"Fix it\",\"state\":\"OPEN\",\"headRefName\":\"feature/pr-42\"}' ;;\n  \
         *) exit 1 ;;\nesac\n",
    );
}

/// A repository `name` in `root` with one commit, whose GitHub remote is
/// octo/hello.
fn repository(root: &Path, name: &str) -> PathBuf {
    let repo = root.join(name);
    std::fs::create_dir_all(&repo).expect("make the repository");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(
        &repo,
        &["remote", "add", "origin", "git@github.com:octo/hello.git"],
    );
    repo
}

/// A project, added from its path, and an agent in it; their ids.
fn a_project_and_an_agent_in_it(root: &Path, repo: &Path) -> (String, String) {
    let run = ok(dux(
        root,
        &[
            "projects",
            "add",
            repo.to_str().expect("a UTF-8 path"),
            "--yes",
        ],
        "",
    ));
    let project = last_line(&run);
    let run = ok(dux(root, &["projects", "ls", "-q"], ""));
    assert_eq!(run.stdout(), format!("{project}\n"));

    // An agent in it, waited for, its id printed last.
    let run = ok(dux(
        root,
        &[
            "agents",
            "add",
            "--project",
            "hello",
            "--name",
            "feat-a",
            "--yes",
        ],
        "",
    ));
    let agent = last_line(&run);
    let run = ok(dux(root, &["agents", "ls", "--format", "json"], ""));
    let agents: serde_json::Value =
        serde_json::from_str(&run.stdout()).expect("agents ls --format json is JSON");
    assert_eq!(agents[0]["id"], agent.as_str(), "{agents}");
    assert_eq!(agents[0]["name"], "feat-a");
    assert_eq!(agents[0]["provider"], "claude");
    // The table's WORKTREE column is the whole path, as the JSON's is.
    let path = agents[0]["worktree_path"]
        .as_str()
        .expect("a worktree path")
        .to_string();
    let run = ok(dux(root, &["agents", "ls"], ""));
    let row = run.stdout().lines().nth(1).unwrap_or_default().to_string();
    assert!(row.contains(&format!(" {path} ")), "{}", run.stdout());
    // The last column counts browsers, and nobody has the agent open yet.
    let header = run.stdout().lines().next().unwrap_or_default().to_string();
    assert!(header.trim_end().ends_with("TABS   BROWSERS"), "{header}");
    assert!(row.trim_end().ends_with(" 0"), "{row}");
    (project, agent)
}

/// A project's provider, auto-reopen and startup command change what `show`
/// reads, and an unknown provider is refused before anything is sent.
fn project_settings_through_the_command_line(root: &Path) {
    let shown = ok(dux(root, &["projects", "show", "hello"], "")).stdout();
    assert!(shown.contains("inherits_default_provider: true"), "{shown}");
    assert!(
        shown.contains("auto_reopen: inherits the global setting"),
        "{shown}"
    );
    assert!(shown.contains("startup_command: (none)"), "{shown}");
    assert!(shown.contains("startup_command_set: false"), "{shown}");

    let run = ok(dux(
        root,
        &[
            "projects",
            "set",
            "hello",
            "--provider",
            "claude",
            "--auto-reopen",
            "--startup-command",
            "true",
            "--yes",
        ],
        "",
    ));
    assert!(
        run.stdout().contains(
            "Project hello now uses claude for new agents. Startup auto-reopen is now enabled for \
             project hello. Its agents come back only if the global auto-reopen setting is on, and \
             then only those that allow it and were running when dux stopped. Project hello now \
             runs its startup command in new worktrees."
        ),
        "{}",
        run.stdout()
    );
    let shown = ok(dux(root, &["projects", "show", "hello"], "")).stdout();
    assert!(
        shown.contains("explicit_default_provider: claude"),
        "{shown}"
    );
    assert!(
        shown.contains("inherits_default_provider: false"),
        "{shown}"
    );
    assert!(shown.contains("auto_reopen: on"), "{shown}");
    assert!(shown.contains("startup_command: true"), "{shown}");
    assert!(shown.contains("startup_command_set: true"), "{shown}");

    let refused = dux(
        root,
        &["projects", "set", "hello", "--provider", "ghost", "--yes"],
        "",
    );
    assert_eq!(refused.code(), 2, "{}", refused.stderr());
    assert_eq!(
        refused.stderr(),
        "Provider \"ghost\" is not configured. Pick one of the configured providers.\n"
    );

    ok(dux(
        root,
        &[
            "projects",
            "set",
            "hello",
            "--inherit-provider",
            "--no-auto-reopen",
            "--no-startup-command",
            "--yes",
        ],
        "",
    ));
    let shown = ok(dux(root, &["projects", "show", "hello"], "")).stdout();
    assert!(shown.contains("inherits_default_provider: true"), "{shown}");
    assert!(shown.contains("auto_reopen: off"), "{shown}");
    assert!(shown.contains("startup_command: (none)"), "{shown}");
    assert!(shown.contains("startup_command_set: false"), "{shown}");
}

/// A project's variables are set and removed one at a time, leaving the
/// others; a value is printed only with --show, and one no agent could start
/// with is refused without being repeated.
fn project_environment_through_the_command_line(root: &Path, port: u16) {
    for (name, value) in [("API_TOKEN", "s3cret-token\n"), ("PORT", "8080")] {
        let run = ok(dux(
            root,
            &["projects", "env", "set", "hello", name, "--stdin", "--yes"],
            value,
        ));
        assert_eq!(
            run.stdout(),
            format!(
                "Set {name} in project hello's environment (the value is not shown). Agents and \
                 terminals of the project started from now on get it; running ones keep what \
                 they started with.\n"
            )
        );
    }
    let names = ok(dux(root, &["projects", "env", "ls", "hello"], "")).stdout();
    assert_eq!(names, "NAME\nAPI_TOKEN\nPORT\n");
    let shown = ok(dux(root, &["projects", "env", "ls", "hello", "--show"], "")).stdout();
    assert!(shown.contains("s3cret-token"), "{shown}");

    let refused = dux(
        root,
        &[
            "projects", "env", "set", "hello", "PORT", "--stdin", "--yes",
        ],
        "leak-${unclosed",
    );
    assert_eq!(refused.code(), 1, "{}", refused.stderr());
    assert!(!refused.stderr().contains("leak"), "{}", refused.stderr());
    assert!(
        refused.stderr().contains("was not saved"),
        "{}",
        refused.stderr()
    );

    let asked = dux(root, &["projects", "env", "rm", "hello", "API_TOKEN"], "");
    assert_eq!(asked.code(), 3, "{}", asked.stderr());
    assert!(
        asked.stderr().starts_with(
            "Remove API_TOKEN from project hello's environment on this machine's dux?"
        ),
        "{}",
        asked.stderr()
    );
    ok(dux(
        root,
        &["projects", "env", "rm", "hello", "API_TOKEN", "--yes"],
        "",
    ));
    let projects = get(port, "/api/v1/projects");
    assert_eq!(projects[0]["env"], serde_json::json!({ "PORT": "8080" }));
    let gone = dux(
        root,
        &["projects", "env", "rm", "hello", "API_TOKEN", "--yes"],
        "",
    );
    assert_eq!(gone.code(), 1, "{}", gone.stderr());
}

/// An agent's provider and auto-reopen, a tab's provider, and a rename with
/// its branch change what `show` reads.
fn agent_settings_and_rename_through_the_command_line(root: &Path) {
    let run = ok(dux(
        root,
        &[
            "agents",
            "add",
            "--project",
            "hello",
            "--name",
            "settings-a",
            "--yes",
        ],
        "",
    ));
    let agent = last_line(&run);
    let shown = ok(dux(root, &["agents", "show", "settings-a"], "")).stdout();
    assert!(shown.contains("provider: claude"), "{shown}");
    assert!(shown.contains("auto_reopen: on"), "{shown}");

    let run = ok(dux(
        root,
        &[
            "agents",
            "set",
            "settings-a",
            "--provider",
            "codex",
            "--no-auto-reopen",
            "--yes",
        ],
        "",
    ));
    assert!(
        run.stdout().contains(
            "Agent settings-a now uses codex when it next starts. Startup auto-reopen is now \
             disabled for agent settings-a, so it will not come back when dux starts. A running \
             agent keeps its current provider until then."
        ),
        "{}",
        run.stdout()
    );
    let shown = ok(dux(root, &["agents", "show", "settings-a"], "")).stdout();
    assert!(shown.contains("provider: codex"), "{shown}");
    assert!(shown.contains("auto_reopen: off"), "{shown}");

    let run = ok(dux(
        root,
        &[
            "agents",
            "tabs",
            "add",
            "settings-a",
            "--provider",
            "claude",
            "--yes",
        ],
        "",
    ));
    let tab = last_line(&run);
    ok(dux(
        root,
        &["agents", "tabs", "stop", "settings-a", &tab, "--yes"],
        "",
    ));
    let run = ok(dux(
        root,
        &[
            "agents",
            "tabs",
            "set",
            "settings-a",
            &tab,
            "--provider",
            "codex",
            "--yes",
        ],
        "",
    ));
    assert!(
        run.stdout().contains("now uses codex when it next starts"),
        "{}",
        run.stdout()
    );
    let shown = ok(dux(root, &["agents", "show", "settings-a"], "")).stdout();
    assert!(shown.contains(&format!("{tab} (codex, codex,")), "{shown}");
    rename_an_agent_and_its_branch(root, &agent);
}

/// A title-only rename, then one that moves the git branch too, each waiting
/// for the outcome before it prints it.
fn rename_an_agent_and_its_branch(root: &Path, agent: &str) {
    let run = ok(dux(
        root,
        &["agents", "rename", "settings-a", "settings-b", "--yes"],
        "",
    ));
    assert_eq!(
        run.stdout(),
        "Renamed agent to \"settings-b\". Its git branch is still called \"settings-a\".\n"
    );
    let run = ok(dux(
        root,
        &[
            "agents",
            "rename",
            "settings-b",
            "settings-branch",
            "--rename-branch",
            "--yes",
        ],
        "",
    ));
    assert_eq!(
        run.stdout(),
        "Renamed agent and its git branch to \"settings-branch\". The branch was called \
         \"settings-a\".\n"
    );
    let shown = ok(dux(root, &["agents", "show", "settings-branch"], "")).stdout();
    assert!(shown.contains("branch: settings-branch"), "{shown}");
    ok(dux(
        root,
        &[
            "agents",
            "rm",
            "settings-branch",
            "--delete-worktree",
            "--yes",
        ],
        "",
    ));
    let listed = ok(dux(root, &["agents", "ls", "-q"], "")).stdout();
    assert!(!listed.lines().any(|line| line == agent), "{listed}");
}

/// The repairs, each printing how its work ended rather than that it was
/// asked for.
fn repairs_through_the_command_line(root: &Path, port: u16, repo: &Path, agent: &str) {
    a_reload_here_and_through_a_remote(root, port);
    the_base_branch_switched_and_back(root, repo);
    the_startup_command_rerun_and_its_logs(root, agent);
    let run = ok(dux(
        root,
        &["agents", "stop", agent, "--force", "--yes"],
        "",
    ));
    assert!(
        !run.stdout().trim().is_empty(),
        "the stop says how it ended"
    );
    let run = ok(dux(
        root,
        &["agents", "start", agent, "--force", "--yes"],
        "",
    ));
    assert!(
        !run.stdout().trim().is_empty(),
        "the start says how it ended"
    );
    a_working_copy_recreated_once_its_folder_is_gone(root);
}

/// A reload of this dux, then of a saved remote that names it.
fn a_reload_here_and_through_a_remote(root: &Path, port: u16) {
    let run = ok(dux(root, &["reload"], ""));
    assert!(
        run.stdout().starts_with("Configuration reloaded."),
        "{}",
        run.stdout()
    );
    ok(dux(
        root,
        &["remote", "add", "here", &format!("http://127.0.0.1:{port}")],
        "",
    ));
    let run = ok(dux(root, &["--remote", "here", "reload"], ""));
    assert!(
        run.stdout().starts_with("Configuration reloaded."),
        "{}",
        run.stdout()
    );
    ok(dux(root, &["remote", "rm", "here"], ""));
}

/// The base branch switched, refused for a branch that is not there, and
/// switched back.
fn the_base_branch_switched_and_back(root: &Path, repo: &Path) {
    git(repo, &["branch", "develop"]);
    let run = ok(dux(
        root,
        &["projects", "set-base", "hello", "develop", "--yes"],
        "",
    ));
    assert_eq!(
        run.stdout(),
        "Checked out \"develop\" for project \"hello\". New worktrees branch from \"develop\" \
         now.\n"
    );
    assert_eq!(git(repo, &["symbolic-ref", "--short", "HEAD"]), "develop");
    let refused = dux(
        root,
        &["projects", "set-base", "hello", "ghost", "--yes"],
        "",
    );
    assert_eq!(refused.code(), 1, "{}", refused.stderr());
    assert!(refused.stderr().contains("ghost"), "{}", refused.stderr());
    ok(dux(
        root,
        &["projects", "set-base", "hello", "main", "--yes"],
        "",
    ));
    assert_eq!(git(repo, &["symbolic-ref", "--short", "HEAD"]), "main");
}

/// The startup command run again in `agent`'s worktree, then its logs read
/// for the agent and for the project.
fn the_startup_command_rerun_and_its_logs(root: &Path, agent: &str) {
    ok(dux(
        root,
        &[
            "projects",
            "set",
            "hello",
            "--startup-command",
            "echo provisioned",
            "--yes",
        ],
        "",
    ));
    let run = ok(dux(
        root,
        &["agents", "startup", "rerun", agent, "--yes"],
        "",
    ));
    assert_eq!(
        run.stdout(),
        "Startup command completed for project \"hello\". Open the agent's startup command \
         logs to view the latest run.\n"
    );
    let newest = ok(dux(root, &["agents", "startup", "logs", agent], "")).stdout();
    assert!(newest.contains("provisioned"), "{newest}");
    let listed = ok(dux(
        root,
        &["agents", "startup", "logs", agent, "--list"],
        "",
    ))
    .stdout();
    let name = listed
        .lines()
        .nth(1)
        .and_then(|row| row.split_whitespace().next())
        .unwrap_or_else(|| panic!("a log is listed: {listed}"))
        .to_string();
    let named = ok(dux(
        root,
        &["agents", "startup", "logs", agent, "--name", &name],
        "",
    ))
    .stdout();
    assert_eq!(named, newest);
    let project = ok(dux(root, &["projects", "startup", "logs", "hello"], "")).stdout();
    assert!(project.contains("provisioned"), "{project}");
    ok(dux(
        root,
        &["projects", "set", "hello", "--no-startup-command", "--yes"],
        "",
    ));
}

/// A recreate refused while the working copy is there, then made right after
/// its folder is deleted, with nothing showing the agent.
fn a_working_copy_recreated_once_its_folder_is_gone(root: &Path) {
    ok(dux(
        root,
        &[
            "agents",
            "add",
            "--project",
            "hello",
            "--name",
            "repair-a",
            "--yes",
        ],
        "",
    ));
    let refused = dux(root, &["agents", "recreate", "repair-a", "--yes"], "");
    assert_eq!(refused.code(), 1, "{}", refused.stderr());
    assert!(
        refused.stderr().contains("nothing to recreate"),
        "{}",
        refused.stderr()
    );
    let shown = ok(dux(root, &["agents", "show", "repair-a"], "")).stdout();
    let worktree = shown
        .lines()
        .find_map(|line| line.strip_prefix("worktree_path: "))
        .expect("the agent has a worktree")
        .to_string();
    ok(dux(root, &["agents", "stop", "repair-a", "--yes"], ""));
    std::fs::remove_dir_all(&worktree).expect("remove the working copy");
    // Nothing shows the agent, so the command's own look is what sees it gone.
    let run = ok(dux(root, &["agents", "recreate", "repair-a", "--yes"], ""));
    assert!(
        run.stdout()
            .starts_with("Recreated the working copy for agent \"repair-a\""),
        "{}",
        run.stdout()
    );
    assert!(
        Path::new(&worktree).join(".git").exists(),
        "the copy is back"
    );
    ok(dux(
        root,
        &["agents", "rm", "repair-a", "--delete-worktree", "--yes"],
        "",
    ));
}

/// The agent's only tab cannot be closed; a second one is stopped, over a
/// browser watching it only when told to, and closed.
fn the_agents_tabs(root: &Path, port: u16, agent: &str) {
    // Its only tab cannot be closed: the engine's own sentence, and a
    // non-zero exit.
    let run = dux(
        root,
        &["agents", "tabs", "rm", "feat-a", "claude", "--yes"],
        "",
    );
    assert_eq!(run.code(), 1, "{}", run.stderr());
    assert_eq!(
        run.stderr(),
        "This is the agent's only tab, so closing it would leave the agent with no tab at \
         all. Detach the agent instead to stop everything it is running, or add another tab \
         first.\n"
    );

    // A second tab, stopped, then closed.
    let run = ok(dux(root, &["agents", "tabs", "add", "feat-a", "--yes"], ""));
    let tab = last_line(&run);
    let run = ok(dux(root, &["agents", "tabs", "ls", "feat-a", "-q"], ""));
    assert!(
        run.stdout().ends_with(&format!("{tab}\n")),
        "{}",
        run.stdout()
    );
    // A browser with the tab open that has not claimed it shows only the
    // take-over card, so it does not stand in the way of a plain stop.
    let covered = watch_tab(port, agent, &tab);
    let run = ok(dux(
        root,
        &["agents", "tabs", "stop", "feat-a", &tab, "--yes"],
        "",
    ));
    assert!(run.stdout().starts_with("Stopped the "), "{}", run.stdout());
    drop(covered);
    // The stopped tab takes the pin, and asking again says it already has it.
    let run = ok(dux(
        root,
        &["agents", "tabs", "make-first", "feat-a", &tab, "--yes"],
        "",
    ));
    assert!(
        run.stdout().ends_with(
            " tab is the first tab of feat-a now, so it is the one that starts and resumes the \
             agent.\n"
        ),
        "{}",
        run.stdout()
    );
    let run = ok(dux(
        root,
        &["agents", "tabs", "make-first", "feat-a", &tab, "--yes"],
        "",
    ));
    assert!(
        run.stdout()
            .ends_with(" tab already is the first tab of feat-a, so nothing changed.\n"),
        "{}",
        run.stdout()
    );
    let listed = get(port, &format!("/api/v1/sessions/{agent}"));
    assert_eq!(listed["slot_tab_id"], tab.as_str(), "{listed}");
    ok(dux(
        root,
        &["agents", "tabs", "rm", "feat-a", &tab, "--yes"],
        "",
    ));
}

/// A project terminal, listed and closed.
fn a_project_terminal(root: &Path) {
    let run = ok(dux(
        root,
        &["terminals", "add", "--project", "hello", "--yes"],
        "",
    ));
    let terminal = last_line(&run);
    let run = ok(dux(root, &["terminals", "ls", "-q"], ""));
    assert_eq!(run.stdout(), format!("{terminal}\n"));
    // The last column counts browsers, and nobody has the terminal open.
    let run = ok(dux(root, &["terminals", "ls"], ""));
    let header = run.stdout().lines().next().unwrap_or_default().to_string();
    let last_two: Vec<&str> = header.split_whitespace().rev().take(2).collect();
    assert_eq!(last_two, ["BROWSERS", "RUNNING"], "{header}");
    let row = run.stdout().lines().nth(1).unwrap_or_default().to_string();
    assert!(row.trim_end().ends_with(" 0"), "{row}");
    ok(dux(root, &["terminals", "rm", &terminal, "--yes"], ""));
}

/// The worktree of agent `name`, made and then left behind by deleting the
/// agent alone.
fn worktree_left_by(root: &Path, name: &str) -> String {
    let run = ok(dux(
        root,
        &[
            "agents",
            "add",
            "--project",
            "hello",
            "--name",
            name,
            "--yes",
        ],
        "",
    ));
    let agent = last_line(&run);
    let run = ok(dux(root, &["agents", "show", &agent], ""));
    let path = run
        .stdout()
        .lines()
        .find_map(|line| line.strip_prefix("worktree_path: "))
        .expect("the agent has a worktree")
        .to_string();
    ok(dux(root, &["agents", "rm", &agent, "--yes"], ""));
    assert!(
        Path::new(&path).exists(),
        "deleting the agent alone keeps it"
    );
    path
}

/// A worktree no agent has is removed by folder or branch, asking first; its
/// branch is kept unless told otherwise, and one an agent uses is refused in
/// the dux's words.
fn worktrees_no_agent_has_removed(root: &Path, repo: &Path) {
    let kept = worktree_left_by(root, "feat-b");
    let asked = dux(
        root,
        &["projects", "worktrees", "rm", "hello", "feat-b"],
        "",
    );
    assert_eq!(asked.code(), 3, "{}", asked.stderr());
    assert!(
        asked.stderr().starts_with(&format!(
            "Keep branch feat-b (--delete-branch deletes it too) and remove the worktree at \
             {kept} from project hello on this machine's dux?"
        )),
        "{}",
        asked.stderr()
    );
    assert!(
        Path::new(&kept).exists(),
        "an unanswered question changes nothing"
    );
    let run = ok(dux(
        root,
        &["projects", "worktrees", "rm", "hello", &kept, "--yes"],
        "",
    ));
    assert_eq!(
        run.stdout(),
        format!("Removed the worktree at {kept}. Its branch feat-b was kept.\n")
    );
    assert!(!Path::new(&kept).exists());
    assert_eq!(git(repo, &["branch", "--list", "feat-b"]), "feat-b");

    let deleted = worktree_left_by(root, "feat-c");
    let run = ok(dux(
        root,
        &[
            "projects",
            "worktrees",
            "rm",
            "hello",
            "feat-c",
            "--delete-branch",
            "--yes",
        ],
        "",
    ));
    assert_eq!(
        run.stdout(),
        format!("Removed the worktree at {deleted} and deleted its branch \"feat-c\".\n")
    );
    assert!(!Path::new(&deleted).exists());
    assert_eq!(git(repo, &["branch", "--list", "feat-c"]), "");

    let run = ok(dux(root, &["agents", "ls", "--format", "json"], ""));
    let agents: serde_json::Value =
        serde_json::from_str(&run.stdout()).expect("agents ls --format json is JSON");
    let held = agents
        .as_array()
        .expect("agents ls --format json is a list")
        .iter()
        .find(|agent| agent["name"] == "feat-a")
        .and_then(|agent| agent["worktree_path"].as_str())
        .expect("feat-a still has a worktree")
        .to_string();
    let refused = dux(
        root,
        &["projects", "worktrees", "rm", "hello", "feat-a", "--yes"],
        "",
    );
    assert_eq!(refused.code(), 3, "{}", refused.stderr());
    assert!(
        refused.stderr().starts_with(&format!(
            "An agent is working in {held}, or one is being created on it. Delete that agent first \
             (deleting a standalone agent leaves its folder in place)."
        )),
        "{}",
        refused.stderr()
    );
}

/// Remove a worktree whose read-only subfolder stops git from emptying it,
/// returning the left-over folder path once it is writable again.
fn leave_worktree_folder_behind(root: &Path, branch: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let folder = worktree_left_by(root, branch);
    // Something git cannot empty, so its removal leaves the folder.
    let held = Path::new(&folder).join(".astro");
    std::fs::create_dir_all(&held).expect("make a folder in the worktree");
    std::fs::write(held.join("lock"), "x").expect("write a file in it");
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555))
        .expect("make the folder read-only");
    let unfinished = dux(
        root,
        &[
            "projects",
            "worktrees",
            "rm",
            "hello",
            branch,
            "--delete-branch",
            "--yes",
        ],
        "",
    );
    assert_ne!(
        unfinished.code(),
        0,
        "git emptied a folder with no write permission, which it does only for root, so \
         nothing was left over: run this test as a user other than root"
    );
    // The folder stays, so the removal is reported as unfinished and the
    // branch is kept with it.
    assert_eq!(unfinished.code(), 1, "{}", unfinished.stderr());
    assert!(
        unfinished
            .stderr()
            .starts_with("Something kept writing into "),
        "{}",
        unfinished.stderr()
    );
    assert!(
        unfinished.stderr().contains("so the folder is still there"),
        "{}",
        unfinished.stderr()
    );
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755))
        .expect("make the folder writable again");
    folder
}

/// A worktree whose removal git could not finish leaves its folder behind:
/// the removal's outcome is unknown, the folder is listed with the branch it
/// keeps, and deleting it asks first, naming the folder and the branch, which
/// goes only when named, since nothing records who made it.
fn a_left_over_folder_listed_and_deleted(root: &Path, repo: &Path) {
    let folder = leave_worktree_folder_behind(root, "feat-d");

    let listed = ok(dux(root, &["projects", "leftovers", "ls", "hello"], "")).stdout();
    assert!(listed.contains(&folder), "{listed}");
    assert!(listed.contains("feat-d"), "{listed}");
    // The worktree manager keeps no record of who made the branch.
    assert!(listed.contains("feat-d: not recorded"), "{listed}");

    // Every deletable branch is every one dux created, so this one is kept.
    let asked = dux(
        root,
        &[
            "projects",
            "leftovers",
            "rm",
            "hello",
            &folder,
            "--delete-branches",
        ],
        "",
    );
    assert_eq!(asked.code(), 3, "{}", asked.stderr());
    assert!(
        asked.stderr().starts_with(&format!(
            "Keep branch feat-d (dux does not know its origin; --delete-branch feat-d deletes it \
             too), and delete the left-over folder at {folder} of project hello on this \
             machine's dux?"
        )),
        "{}",
        asked.stderr()
    );
    let named = [
        "projects",
        "leftovers",
        "rm",
        "hello",
        folder.as_str(),
        "--delete-branch",
        "feat-d",
    ];
    let asked = dux(root, &named, "");
    assert_eq!(asked.code(), 3, "{}", asked.stderr());
    assert!(
        asked.stderr().starts_with(&format!(
            "Delete branch feat-d (dux does not know its origin), and delete the left-over folder \
             at {folder} of project hello on this machine's dux?"
        )),
        "{}",
        asked.stderr()
    );
    let run = ok(dux(root, &[&named[..], &["--yes"]].concat(), ""));
    assert!(
        run.stdout()
            .starts_with(&format!("Deleted the left-over folder at {folder}")),
        "{}",
        run.stdout()
    );
    assert!(!Path::new(&folder).exists());
    assert_eq!(git(repo, &["branch", "--list", "feat-d"]), "");
    let listed = ok(dux(
        root,
        &["projects", "leftovers", "ls", "hello", "-q"],
        "",
    ))
    .stdout();
    assert_eq!(listed, "");
}

/// The worktrees are every one the worktree manager lists, each saying who
/// made it and whether an agent can start in it, a browser that lost
/// its connection while driving the agent stops a plain delete, and deleting
/// the agent over it with its worktree and keeping its branch says what became
/// of each.
fn the_worktrees_then_the_delete(root: &Path, port: u16, repo: &Path, project: &str, agent: &str) {
    let run = ok(dux(
        root,
        &["projects", "worktrees", "ls", "hello", "--format", "json"],
        "",
    ));
    let listed: serde_json::Value =
        serde_json::from_str(&run.stdout()).expect("worktrees ls --format json is JSON");
    let manager = get(port, &format!("/api/v1/projects/{project}/worktrees"));
    let listed_rows = listed.as_array().expect("an array");
    let mut told = listed_rows.clone();
    for row in &mut told {
        let fields = row.as_object_mut().expect("a row");
        fields.remove("made_by");
        fields.remove("agent_can_start");
    }
    let every = ["entries", "persons", "unknown"]
        .iter()
        .flat_map(|list| manager[list].as_array().expect("a list").clone())
        .collect::<Vec<_>>();
    assert_eq!(told, every);
    assert_eq!(listed[0]["agent_id"], agent, "{listed}");
    assert_eq!(listed[0]["made_by"], "dux", "{listed}");
    assert_eq!(listed[0]["agent_can_start"], false, "{listed}");

    let worktree = listed[0]["worktree_path"]
        .as_str()
        .expect("a worktree path")
        .to_string();
    // A browser that drove the agent lost its connection while looking at
    // it: the delete exits 3, names it and the way past it, and changes
    // nothing; told to go ahead over it, the delete runs.
    let run = ok(dux(root, &["agents", "tabs", "ls", "feat-a", "-q"], ""));
    let first_tab = run.stdout().lines().next().unwrap_or_default().to_string();
    lose_while_driving(port, watch_tab(port, agent, &first_tab));
    let delete = [
        "agents",
        "rm",
        "feat-a",
        "--delete-worktree",
        "--keep-branch",
        "--yes",
    ];
    let refused = dux(root, &delete, "");
    assert_eq!(refused.code(), 3, "{}", refused.stderr());
    for says in [
        "Someone was using this until their connection dropped a moment ago:",
        &format!("lost its connection while in tab {first_tab}"),
        "Wait for them to come back and close it, or for the presence grace to run out",
        "--dangerously-ignore-connected",
    ] {
        assert!(
            refused.stderr().contains(says),
            "{says}: {}",
            refused.stderr()
        );
    }
    assert!(
        !refused.stderr().contains("Take it over"),
        "{}",
        refused.stderr()
    );
    assert!(
        Path::new(&worktree).exists(),
        "a refused delete changes nothing"
    );
    let mut forced = delete.to_vec();
    forced.push("--dangerously-ignore-connected");
    let run = ok(dux(root, &forced, ""));
    assert!(
        run.stdout()
            .contains(&format!("worktree: {worktree} removed")),
        "{}",
        run.stdout()
    );
    assert!(
        run.stdout().contains("branch: feat-a kept"),
        "{}",
        run.stdout()
    );
    assert!(
        run.stdout()
            .contains("Its branch \"feat-a\" was kept because you chose to keep it."),
        "{}",
        run.stdout()
    );
    assert!(!Path::new(&worktree).exists());
    assert_eq!(git(repo, &["branch", "--list", "feat-a"]), "feat-a");
    let run = ok(dux(root, &["agents", "ls", "-q"], ""));
    assert_eq!(run.stdout(), "");
}

/// An agent from a pull request of the project's repository, and from one of
/// a repository no project has, which is cloned only when agreed to.
fn agents_from_pull_requests(root: &Path, port: u16) {
    // Once dux has found gh.
    let deadline = Instant::now() + Duration::from_secs(30);
    while get(port, "/api/v1/bootstrap")["gh_available"] != true {
        assert!(Instant::now() < deadline, "dux never found the stand-in gh");
        std::thread::sleep(Duration::from_millis(100));
    }
    let run = ok(dux(
        root,
        &[
            "agents",
            "add",
            "--from-pr",
            "https://github.com/octo/hello/pull/42",
            "--project",
            "hello",
            "--yes",
        ],
        "",
    ));
    let from_pr = last_line(&run);
    let run = ok(dux(root, &["agents", "show", &from_pr], ""));
    assert!(
        run.stdout().contains("branch: feature/pr-42"),
        "{}",
        run.stdout()
    );

    // A pull request of a repository no project has: refused before anything
    // is sent when it is a bare number, and without a terminal or --yes
    // nothing is cloned.
    let other_pr = "https://github.com/octo/other/pull/5";
    let run = dux(root, &["agents", "add", "--from-pr", "42", "--yes"], "");
    assert_ne!(run.code(), 0);
    assert!(run.stderr().contains("--project"), "{}", run.stderr());
    let run = dux(root, &["agents", "add", "--from-pr", other_pr], "");
    assert_ne!(run.code(), 0);
    assert!(
        run.stderr().contains("There is no terminal to ask on"),
        "{}",
        run.stderr()
    );
    let start = get(port, "/api/v1/browse")["path"]
        .as_str()
        .expect("the start folder")
        .to_string();
    let cloned = Path::new(&start).join("other");
    assert!(!cloned.exists());

    // With --yes it is cloned into the start folder, added as a project, and
    // the agent is on the pull request's branch.
    let run = ok(dux(
        root,
        &["agents", "add", "--from-pr", other_pr, "--yes"],
        "",
    ));
    let from_other = last_line(&run);
    assert!(cloned.join(".git").exists());
    let run = ok(dux(root, &["agents", "show", &from_other], ""));
    assert!(
        run.stdout().contains("branch: feature/other-5"),
        "{}",
        run.stdout()
    );

    // The repository now has a project, so --path has nothing to do.
    let run = dux(
        root,
        &[
            "agents",
            "add",
            "--from-pr",
            other_pr,
            "--path",
            "/nowhere",
            "--yes",
        ],
        "",
    );
    assert_ne!(run.code(), 0);
    assert!(
        run.stderr().contains("nothing to clone or add"),
        "{}",
        run.stderr()
    );
}

/// Two projects on one repository are refused, naming both.
fn two_projects_on_one_repository_are_refused(root: &Path) {
    let twin = repository(root, "hello-twin");
    ok(dux(
        root,
        &[
            "projects",
            "add",
            twin.to_str().expect("a UTF-8 path"),
            "--yes",
        ],
        "",
    ));
    let run = dux(
        root,
        &[
            "agents",
            "add",
            "--from-pr",
            "https://github.com/octo/hello/pull/42",
            "--yes",
        ],
        "",
    );
    assert_ne!(run.code(), 0);
    assert!(
        run.stderr().contains("hello") && run.stderr().contains("hello-twin"),
        "{}",
        run.stderr()
    );
}
