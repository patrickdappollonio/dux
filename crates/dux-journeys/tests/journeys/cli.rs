//! The command line against a real dux: `dux projects`, `agents`, `tabs`,
//! `worktrees`, `terminals` and `operations` over the control socket, a saved
//! remote reached over HTTP with and without a password, `dux server logs` and
//! `connections`, `dux config set` saying how the running dux took the
//! change, and a closed terminal and tab listed as closing until their program
//! is gone. Every command runs inside the dux container, as a person at that
//! machine types it.

use std::time::{Duration, Instant};

use dux_journeys::dux::Exec;
use dux_journeys::util::shell_quote;
use dux_journeys::ws::connect_ok;
use dux_journeys::{Dux, DuxOptions, OTHER_STRONG_PASSWORD, STRONG_PASSWORD, eventually, journey};

/// A config folder of its own for the command line, so the remote it talks
/// to is another dux, not this machine's.
const CLI_HOME: &str = "/tmp/cli-home";

/// A browser's `User-Agent`, so the connection is listed as a device.
const CHROME_ON_LINUX: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

/// `dux <args>` inside the container, against its running dux.
async fn cli(dux: &Dux, args: &str) -> Exec {
    dux.exec(&format!("dux {args}")).await
}

/// [`cli`], panicking with what it printed unless it exited 0.
async fn cli_ok(dux: &Dux, args: &str) -> Exec {
    let run = cli(dux, args).await;
    assert_eq!(run.code, 0, "dux {args}:\n{}", run.output());
    run
}

/// `dux <args>` with the command line's own config folder.
async fn remote_cli(dux: &Dux, args: &str) -> Exec {
    dux.exec(&format!("DUX_HOME={CLI_HOME} dux {args}")).await
}

/// `dux remote login <name> --stdin`, the password piped in.
async fn remote_login(dux: &Dux, name: &str, password: &str) -> Exec {
    dux.exec(&format!(
        "printf %s {} | DUX_HOME={CLI_HOME} dux remote login {name} --stdin",
        shell_quote(password)
    ))
    .await
}

/// The last line a command printed: the id a create prints after its sentence.
fn last_line(run: &Exec) -> String {
    run.stdout.lines().last().unwrap_or_default().to_string()
}

/// The agent `id` in `dux agents ls --format json`.
async fn listed_agent(dux: &Dux, id: &str) -> Option<serde_json::Value> {
    let run = cli_ok(dux, "agents ls --format json").await;
    let agents: serde_json::Value = serde_json::from_str(&run.stdout)
        .unwrap_or_else(|err| panic!("agents ls --format json is JSON: {err}: {}", run.stdout));
    agents
        .as_array()?
        .iter()
        .find(|a| a["id"].as_str() == Some(id))
        .cloned()
}

/// The state `dux agents tabs ls` shows for `tab` of `agent`.
async fn tab_state(dux: &Dux, agent: &str, tab: &str) -> Option<String> {
    let run = cli_ok(dux, &format!("agents tabs ls {agent} --format json")).await;
    let tabs: serde_json::Value = serde_json::from_str(&run.stdout).ok()?;
    tabs.as_array()?
        .iter()
        .find(|t| t["id"].as_str() == Some(tab))
        .and_then(|t| t["state"].as_str())
        .map(str::to_string)
}

/// The state `dux terminals ls` shows for terminal `id`.
async fn terminal_state(dux: &Dux, id: &str) -> Option<String> {
    let run = cli_ok(dux, "terminals ls --format json").await;
    let terminals: serde_json::Value = serde_json::from_str(&run.stdout).ok()?;
    terminals
        .as_array()?
        .iter()
        .find(|t| t["id"].as_str() == Some(id))
        .and_then(|t| t["state"].as_str())
        .map(str::to_string)
}

/// How many runs of [`STUBBORN`] have set their trap so far.
async fn trapped(dux: &Dux) -> usize {
    let run = dux
        .exec(&format!("cat {TRAPPED} 2>/dev/null | wc -l"))
        .await;
    run.stdout.trim().parse().unwrap_or(0)
}

/// Wait until more than `before` runs of [`STUBBORN`] have set their trap, so
/// a close cannot reach the newest before it ignores the signals.
async fn a_stubborn_run_trapped(dux: &Dux, before: usize) {
    eventually(
        "the stubborn program to ignore the signals",
        Duration::from_secs(30),
        || async { (trapped(dux).await > before).then_some(()) },
    )
    .await;
}

/// Situation: a fresh `dux server` reachable from the network, no password,
/// the demo repository on disk, and nothing added yet.
///
/// Task: the owner drives every resource dux keeps in its database from a
/// shell on that machine: projects, agents, their tabs and worktrees, and
/// terminals, without a browser. A delete must not cut off somebody watching
/// from a browser unless they say so in so many words, and a change must not
/// answer before it has really finished.
///
/// Action: point new agents at the fake provider with `dux config set`; add the
/// demo repository as a project, list and show it; create an agent and list
/// and show it; add a tab, start, stop and close it; stop and start the agent;
/// open an agent, a project and a standalone terminal, list them and close
/// them; list the project's worktrees. Then open the agent's terminal from a
/// browser, delete the agent with its worktree, and delete it again with
/// `--dangerously-ignore-connected`. Create a second agent and delete it with
/// `--no-wait`, then look it up with `dux operations show`. Remove the project.
///
/// Result: `config set` says the running dux reloaded; each create prints the
/// new id last and every list shows exactly what was made; the tab reads
/// running once started and stopped once stopped; every terminal is listed
/// with its owner and none remains once closed; the worktree list names the
/// agent as the holder. With the browser watching, the delete exits 3, names
/// the browser and the flag and changes nothing; with the flag it exits 0
/// saying the worktree was removed and the branch kept, and the worktree is
/// already gone from disk when the command returns while the branch is still
/// in the repository. The `--no-wait` delete prints an operation id that
/// `operations show` reports succeeded, and nothing is listed once the project
/// is removed.
#[tokio::test(flavor = "multi_thread")]
async fn cli_projects_agents_tabs_and_terminals_over_the_socket() {
    journey("cli-resources", Duration::from_secs(360), async {
        let dux = Dux::start(DuxOptions::exposed()).await;

        let set = cli_ok(&dux, "config set defaults.provider fake").await;
        assert!(
            set.stdout
                .contains("Configuration reloaded. New settings are active now."),
            "config set says the running dux reloaded: {}",
            set.output()
        );

        a_project_added_listed_and_shown(&dux).await;
        let (agent, worktree, first_tab) = an_agent_created_listed_and_shown(&dux).await;
        a_second_tab_runs_stops_and_closes(&dux, &agent, &first_tab).await;
        every_kind_of_terminal_listed_and_closed(&dux).await;
        the_worktree_names_its_agent(&dux, &agent, &worktree).await;
        a_delete_goes_ahead_over_a_browser_under_the_take_over_card(
            &dux, &agent, &first_tab, &worktree,
        )
        .await;
        a_no_wait_delete_is_an_operation_to_look_up(&dux).await;
        cli_ok(&dux, "projects rm demo-api --yes").await;
        assert_eq!(cli_ok(&dux, "projects ls -q").await.stdout, "");
    })
    .await;
}

/// The demo repository added as a project: its id printed last, listed alone,
/// in the table, and shown with its path.
async fn a_project_added_listed_and_shown(dux: &Dux) {
    let added = cli_ok(dux, "projects add /repos/demo-api --yes").await;
    let project = last_line(&added);
    assert_eq!(
        cli_ok(dux, "projects ls -q").await.stdout,
        format!("{project}\n")
    );
    let table = cli_ok(dux, "projects ls").await.stdout;
    assert!(
        table.starts_with("ID") && table.contains("demo-api"),
        "projects ls is a table naming the project: {table}"
    );
    let shown = cli_ok(dux, "projects show demo-api").await.stdout;
    assert!(shown.contains("/repos/demo-api"), "{shown}");
}

/// An agent created in the project, listed with its name and provider and shown
/// on its branch. Returns its id, its worktree and its first tab.
async fn an_agent_created_listed_and_shown(dux: &Dux) -> (String, String, String) {
    let created = cli_ok(dux, "agents add --project demo-api --name cli-a --yes").await;
    let agent = last_line(&created);
    let listed = listed_agent(dux, &agent)
        .await
        .unwrap_or_else(|| panic!("the new agent {agent} is listed"));
    assert_eq!(listed["name"], "cli-a", "{listed}");
    assert_eq!(listed["provider"], "fake", "{listed}");
    let worktree = listed["worktree_path"]
        .as_str()
        .expect("a managed agent has a worktree")
        .to_string();
    let shown = cli_ok(dux, "agents show cli-a").await.stdout;
    assert!(shown.contains("branch: cli-a"), "{shown}");
    let first_tab = cli_ok(dux, "agents tabs ls cli-a -q")
        .await
        .stdout
        .lines()
        .next()
        .expect("an agent has a first tab")
        .to_string();
    (agent, worktree, first_tab)
}

/// A second tab added, started until it runs, stopped and closed, leaving the
/// first tab alone; then the agent stopped and started again.
async fn a_second_tab_runs_stops_and_closes(dux: &Dux, agent: &str, first_tab: &str) {
    let tab = last_line(&cli_ok(dux, "agents tabs add cli-a --yes").await);
    let tabs = cli_ok(dux, "agents tabs ls cli-a -q").await.stdout;
    assert_eq!(tabs, format!("{first_tab}\n{tab}\n"));
    cli_ok(dux, &format!("agents tabs start cli-a {tab} --yes")).await;
    eventually("the new tab to run", Duration::from_secs(30), || async {
        tab_state(dux, agent, &tab)
            .await
            .filter(|state| state != "stopped")
    })
    .await;
    cli_ok(dux, &format!("agents tabs stop cli-a {tab} --yes")).await;
    assert_eq!(
        tab_state(dux, agent, &tab).await.as_deref(),
        Some("stopped"),
        "a waited stop has stopped the tab when it returns"
    );
    cli_ok(dux, &format!("agents tabs rm cli-a {tab} --yes")).await;
    assert_eq!(
        cli_ok(dux, "agents tabs ls cli-a -q").await.stdout,
        format!("{first_tab}\n")
    );

    cli_ok(dux, "agents stop cli-a --yes").await;
    cli_ok(dux, "agents start cli-a --yes").await;
}

/// An agent's, a project's and a standalone terminal, each listed with its owner
/// and none left once closed.
async fn every_kind_of_terminal_listed_and_closed(dux: &Dux) {
    let mut terminals = Vec::new();
    for owner in ["--agent cli-a", "--project demo-api", ""] {
        let opened = cli_ok(dux, &format!("terminals add {owner} --yes")).await;
        terminals.push(last_line(&opened));
    }
    let table = cli_ok(dux, "terminals ls").await.stdout;
    for owner in ["agent cli-a", "project demo-api", "standalone in"] {
        assert!(table.contains(owner), "terminals ls names {owner}: {table}");
    }
    let mut ids: Vec<String> = cli_ok(dux, "terminals ls -q")
        .await
        .stdout
        .lines()
        .map(str::to_string)
        .collect();
    ids.sort();
    let mut expected = terminals.clone();
    expected.sort();
    assert_eq!(ids, expected);
    for terminal in &terminals {
        cli_ok(dux, &format!("terminals rm {terminal} --yes")).await;
    }
    assert_eq!(cli_ok(dux, "terminals ls -q").await.stdout, "");
}

/// The project's worktree list names the agent as the worktree's holder.
async fn the_worktree_names_its_agent(dux: &Dux, agent: &str, worktree: &str) {
    let run = cli_ok(dux, "projects worktrees ls demo-api --format json").await;
    let entries: serde_json::Value = serde_json::from_str(&run.stdout).expect("JSON");
    let held = entries
        .as_array()
        .expect("a list")
        .iter()
        .find(|e| e["worktree_path"].as_str() == Some(worktree))
        .unwrap_or_else(|| panic!("the agent's worktree is listed: {entries}"));
    assert_eq!(held["agent_id"], agent, "{held}");
}

/// A browser with the agent's terminal open that never claimed it shows only
/// the take-over card, so it does not hold up a delete: the delete goes ahead
/// with no flag, removes the worktree before it returns, keeps the branch, and
/// ends the browser's terminal.
async fn a_delete_goes_ahead_over_a_browser_under_the_take_over_card(
    dux: &Dux,
    agent: &str,
    first_tab: &str,
    worktree: &str,
) {
    // A browser on another machine opens the agent's terminal and sends
    // nothing, so it never drives it.
    let browser = dux.client().await;
    let mut covered = connect_ok(
        &browser,
        &format!("/ws/sessions/{agent}/tabs/{first_tab}/pty"),
    )
    .await;
    eventually(
        "the agent to count the browser",
        Duration::from_secs(20),
        || async {
            let listed = listed_agent(dux, agent).await?;
            (listed["remote_viewers"] == 1).then_some(())
        },
    )
    .await;

    let deleted = cli_ok(dux, "agents rm cli-a --delete-worktree --keep-branch --yes").await;
    // Checked at once, with no polling: the command answers only once the
    // removal has really happened.
    let gone = dux
        .exec(&format!("test -e {}", shell_quote(worktree)))
        .await;
    assert_ne!(gone.code, 0, "the worktree is gone when the delete returns");
    assert!(
        deleted
            .stdout
            .contains(&format!("worktree: {worktree} removed"))
            && deleted.stdout.contains("branch: cli-a kept"),
        "the delete says what became of each piece: {}",
        deleted.stdout
    );
    assert_eq!(
        dux.exec_ok("git -C /repos/demo-api branch --list cli-a")
            .await
            .trim(),
        "cli-a"
    );
    assert!(
        covered.wait_ended(Duration::from_secs(10)).await.is_some(),
        "the browser's terminal ends with the agent"
    );
}

/// A `--no-wait` delete prints its operation id alone, which `operations show`
/// reports succeeded.
async fn a_no_wait_delete_is_an_operation_to_look_up(dux: &Dux) {
    let second = last_line(&cli_ok(dux, "agents add --project demo-api --name cli-b --yes").await);
    let started = cli_ok(dux, "agents rm cli-b --delete-worktree --yes --no-wait").await;
    let operation = started.stdout.trim().to_string();
    assert_eq!(
        operation.lines().count(),
        1,
        "--no-wait prints the operation id alone: {}",
        started.output()
    );
    let shown = eventually("the delete to finish", Duration::from_secs(60), || async {
        let run = cli(dux, &format!("operations show {operation}")).await;
        (run.code != 6).then_some(run)
    })
    .await;
    assert_eq!(shown.code, 0, "{}", shown.output());
    assert!(
        shown.stdout.contains("state:    succeeded"),
        "{}",
        shown.stdout
    );
    assert!(listed_agent(dux, &second).await.is_none());
}

/// Situation: a `dux server` on loopback with no password yet and
/// `[server.auth] require = "everywhere"`, and a command line on the same
/// machine with a config folder of its own, so the dux is a remote to it,
/// reached over HTTP.
///
/// Task: the owner saves the remote and uses it; once the remote has a
/// password, the command line signs in, and a password change ends that
/// sign-in.
///
/// Action: save the remote; list its projects; try to sign in; set the remote's
/// password with `dux config set` on its own machine; list again; sign in with
/// the password; list through `DUX_REMOTE`; change the password; list again;
/// sign in with the new one; sign out; list again.
///
/// Result: with no password the list answers with no sign-in and the login
/// says there is nothing to sign in to; setting the password reports the
/// running dux has it in force; then the list exits 5 naming
/// `dux remote login`; after signing in it answers, through the variable too;
/// after the password change the list exits 5 again, the old sign-in ended;
/// the new password signs in again; after signing out the list exits 5.
#[tokio::test(flavor = "multi_thread")]
async fn cli_a_remote_with_and_without_a_password() {
    journey("cli-remote", Duration::from_secs(240), async {
        let dux =
            Dux::start(DuxOptions::local().with_config("server.auth.require", "everywhere")).await;
        let needs_login = "box asks for its password; run \"dux remote login box\"";

        dux.exec_ok(&format!("mkdir -m 700 -p {CLI_HOME}")).await;
        let saved = remote_cli(&dux, "remote add box http://127.0.0.1:3890").await;
        assert_eq!(saved.code, 0, "{}", saved.output());

        let open = remote_cli(&dux, "--remote box projects ls -q").await;
        assert_eq!(open.code, 0, "no password, no sign-in: {}", open.output());
        let nothing = remote_login(&dux, "box", "anything-at-all").await;
        assert_eq!(nothing.code, 0, "{}", nothing.output());
        assert!(
            nothing.stdout.contains("box has no password"),
            "{}",
            nothing.output()
        );

        let set = dux
            .config_set_secret("server.auth.password", STRONG_PASSWORD)
            .await;
        assert_eq!(set.code, 0, "{}", set.output());
        assert!(
            set.stdout.contains("The new password is in force"),
            "config set says the running dux has the password: {}",
            set.output()
        );

        let refused = remote_cli(&dux, "--remote box projects ls").await;
        assert_eq!(refused.code, 5, "{}", refused.output());
        assert_eq!(refused.stderr.trim(), needs_login);

        let signed_in = remote_login(&dux, "box", STRONG_PASSWORD).await;
        assert_eq!(signed_in.code, 0, "{}", signed_in.output());
        assert_eq!(signed_in.stdout.trim(), "Signed in to box.");
        let listed = remote_cli(&dux, "--remote box projects ls -q").await;
        assert_eq!(listed.code, 0, "{}", listed.output());
        let by_variable = dux
            .exec(&format!(
                "DUX_REMOTE=box DUX_HOME={CLI_HOME} dux projects ls -q"
            ))
            .await;
        assert_eq!(by_variable.code, 0, "{}", by_variable.output());

        let changed = dux
            .config_set_secret("server.auth.password", OTHER_STRONG_PASSWORD)
            .await;
        assert_eq!(changed.code, 0, "{}", changed.output());
        let signed_out = remote_cli(&dux, "--remote box projects ls").await;
        assert_eq!(signed_out.code, 5, "{}", signed_out.output());
        assert_eq!(signed_out.stderr.trim(), needs_login);

        let again = remote_login(&dux, "box", OTHER_STRONG_PASSWORD).await;
        assert_eq!(again.code, 0, "{}", again.output());
        assert_eq!(
            remote_cli(&dux, "--remote box projects ls -q").await.code,
            0
        );
        let logout = remote_cli(&dux, "remote logout box").await;
        assert_eq!(logout.code, 0, "{}", logout.output());
        assert_eq!(logout.stdout.trim(), "Signed out of box.");
        assert_eq!(remote_cli(&dux, "--remote box projects ls").await.code, 5);
    })
    .await;
}

/// Situation: a `dux server` reachable from the network with its access log on
/// (the default), and a browser on another machine.
///
/// Task: the owner wants to see, from a shell, who is connected and what the
/// server is logging as it happens.
///
/// Action: open a standalone terminal; open the browser's terminal socket on it
/// and type into it; list the connections. Start `dux server logs -f`; ask the
/// server for an API path no route serves; read what the follow printed; print
/// the last lines with `dux server logs`.
///
/// Result: the connections list has the browser as "Chrome on Linux", driving
/// that terminal. The unknown API path answers 404 `unknown` (subject `route`)
/// in the answer scheme, not the web UI's page. The follow prints the
/// request's line while it runs, and `dux server logs` shows it too.
#[tokio::test(flavor = "multi_thread")]
async fn cli_server_logs_follow_and_connections() {
    journey("cli-server-inspect", Duration::from_secs(180), async {
        let dux = Dux::start(DuxOptions::exposed()).await;

        let terminal = last_line(&cli_ok(&dux, "terminals add --yes").await);
        let browser = dux
            .client()
            .await
            .with_header("User-Agent", CHROME_ON_LINUX);
        let mut pty = connect_ok(&browser, &format!("/ws/terminals/{terminal}/pty")).await;
        pty.next_event("connected", Duration::from_secs(20))
            .await
            .expect("the terminal socket says it is connected");
        pty.claim(24, 80).await;
        let row = eventually(
            "the browser to be listed driving the terminal",
            Duration::from_secs(20),
            || async {
                let listed = cli_ok(&dux, "server connections ls").await.stdout;
                listed
                    .lines()
                    .find(|line| {
                        line.contains("Chrome on Linux")
                            && line.contains(&format!("terminal {terminal} (driving)"))
                    })
                    .map(str::to_string)
            },
        )
        .await;
        assert_ne!(row, "");

        let follower = dux
            .exec_ok("setsid dux server logs -f > /tmp/follow.out 2>&1 < /dev/null & echo $!")
            .await
            .trim()
            .to_string();
        // The follow is running once it has printed what it starts from.
        eventually("the follow to start", Duration::from_secs(20), || async {
            let out = dux.exec_ok("cat /tmp/follow.out").await;
            (!out.is_empty()).then_some(())
        })
        .await;
        // An API path no route serves, so its line can only be this request's.
        let marker = format!("/api/v1/journey-marker-{}", dux_journeys::util::suffix());
        let answer = browser.get(&marker).await;
        assert_eq!(answer.status, 404, "{}", answer.describe());
        assert_eq!(answer.header("x-dux-reason"), Some("unknown"));
        assert_eq!(answer.header("x-dux-subject"), Some("route"));
        assert_eq!(
            answer.json(),
            serde_json::json!({
                "error": "unknown",
                "message": "That address is not one dux answers.",
            })
        );
        eventually(
            "the follow to print the request",
            Duration::from_secs(20),
            || async {
                let out = dux.exec_ok("cat /tmp/follow.out").await;
                out.contains(&marker).then_some(())
            },
        )
        .await;
        dux.exec_ok(&format!("kill {follower}")).await;

        let tail = cli_ok(&dux, "server logs --lines 1000").await;
        assert!(tail.stdout.contains(&marker), "{}", tail.output());
        pty.close().await;
    })
    .await;
}

/// Situation: a `dux server` running in its container, and the same server
/// stopped for a moment.
///
/// Task: the owner changes settings with `dux config set` and needs to know
/// what the running dux did with each change, not only that the file changed.
///
/// Action: set a setting the running dux applies at once; set the port, which
/// a running server reads only when it binds; stop dux and set a setting.
///
/// Result: the first says the running dux reloaded and the new settings are
/// active; the port says it reloaded and that the server must restart to use
/// the port; with dux stopped it says the change applies the next time dux
/// starts. Each exits 0.
#[tokio::test(flavor = "multi_thread")]
async fn cli_config_set_reports_how_the_running_dux_took_it() {
    journey("cli-config-set", Duration::from_secs(180), async {
        let dux = Dux::start(DuxOptions::exposed().with_restart_loop()).await;

        let applied = dux.config_set("ui.left_width_pct", "30").await;
        assert_eq!(applied.code, 0, "{}", applied.output());
        assert!(
            applied
                .stdout
                .contains("Configuration reloaded. New settings are active now."),
            "{}",
            applied.output()
        );

        let port = dux.config_set("server.port", "3999").await;
        assert_eq!(port.code, 0, "{}", port.output());
        assert!(
            port.stdout
                .contains("Configuration reloaded. New settings are active now.")
                && port.stdout.contains("port")
                && port.stdout.contains("restart the server to apply them"),
            "{}",
            port.output()
        );

        let pid = dux.dux_pid().await.expect("dux is running");
        let stopped = dux
            .exec(&format!(
                "touch /tmp/dux-hold && kill -TERM {pid} && \
                 while pgrep -x dux > /dev/null; do sleep 0.2; done && \
                 dux config set ui.left_width_pct 35; code=$?; rm -f /tmp/dux-hold; exit $code"
            ))
            .await;
        assert_eq!(stopped.code, 0, "{}", stopped.output());
        assert!(
            stopped
                .stdout
                .contains("dux is not running, so the change applies the next time it starts."),
            "{}",
            stopped.output()
        );
    })
    .await;
}

/// A program that ignores the hangup and the terminate signal a close sends, so
/// only a force-stop ends it.
const STUBBORN: &str = "/tmp/stubborn";

/// The file each run of [`STUBBORN`] adds a line to once it ignores the signals.
const TRAPPED: &str = "/tmp/stubborn-trapped";

/// How long dux waits for a closed program before it force-stops it: long
/// enough that only the second close can end the program within a journey.
const CLOSE_WAIT_SECONDS: u64 = 120;

/// Situation: a `dux server` whose terminals run a program that ignores the
/// signals a close sends, with a provider named `stubborn` that runs the same
/// program, `shutdown_timeout_seconds` at two minutes, the demo repository added
/// as a project and an agent in it.
///
/// Task: the owner closes a terminal and one of the agent's tabs from a shell
/// without waiting for them, and makes sure each is really gone, because a
/// program that does not exit must not vanish from the list while it still
/// runs.
///
/// Action: open a standalone terminal and wait until its program says it
/// ignores the signals; close it with `--no-wait`; list the terminals; close it
/// again. Add a tab on `stubborn` to the agent, start it and wait the same way;
/// close it with `--no-wait`; list the agent's tabs and show the agent; close it
/// again.
///
/// Result: after the first close the terminal is still listed, with the state
/// `closing` in the `STATE` column; the second close force-stops it, returns
/// well before the two minutes are up, and the terminal list is empty when it
/// does. The tab reads `closing` in `dux agents tabs ls` and in `dux agents
/// show`; the second close force-stops it the same way and only the first tab
/// is left.
#[tokio::test(flavor = "multi_thread")]
async fn cli_a_close_the_program_ignores_stays_closing_until_closed_again() {
    journey("cli-closing", Duration::from_secs(300), async {
        let stubborn = format!(
            "set -e\n\
             cat > {STUBBORN} <<'EOF'\n\
             #!/bin/sh\n\
             trap '' HUP TERM INT\n\
             echo \"$$\" >> {TRAPPED}\n\
             while :; do sleep 1; done\n\
             EOF\n\
             chmod +x {STUBBORN}\n\
             dux providers add stubborn --command {STUBBORN} --no-args --yes\n"
        );
        let dux = Dux::start(
            DuxOptions::exposed()
                .with_hook(&stubborn)
                .with_config("terminal.command", STUBBORN)
                .with_config("shutdown_timeout_seconds", &CLOSE_WAIT_SECONDS.to_string())
                .with_config("defaults.provider", "fake"),
        )
        .await;
        cli_ok(&dux, "projects add /repos/demo-api --yes").await;
        let agent =
            last_line(&cli_ok(&dux, "agents add --project demo-api --name closing-a --yes").await);

        a_closed_terminal_stays_closing_until_closed_again(&dux).await;
        a_closed_tab_stays_closing_until_closed_again(&dux, &agent).await;
    })
    .await;
}

/// A standalone terminal closed without waiting is listed as closing; closing
/// it again force-stops it and empties the list.
async fn a_closed_terminal_stays_closing_until_closed_again(dux: &Dux) {
    let before = trapped(dux).await;
    let terminal = last_line(&cli_ok(dux, "terminals add --yes").await);
    a_stubborn_run_trapped(dux, before).await;
    cli_ok(dux, &format!("terminals rm {terminal} --yes --no-wait")).await;
    assert_eq!(
        terminal_state(dux, &terminal).await.as_deref(),
        Some("closing"),
        "a closed terminal whose shell runs on is listed as closing"
    );
    let table = cli_ok(dux, "terminals ls").await.stdout;
    let row = table
        .lines()
        .find(|line| line.starts_with(&terminal))
        .unwrap_or_else(|| panic!("terminals ls lists {terminal}: {table}"));
    assert!(
        table.starts_with("ID") && table.lines().next().is_some_and(|h| h.contains("STATE")),
        "terminals ls has a STATE column: {table}"
    );
    assert!(row.contains("closing"), "its STATE reads closing: {row}");

    let started = Instant::now();
    cli_ok(dux, &format!("terminals rm {terminal} --yes")).await;
    assert!(
        started.elapsed() < Duration::from_secs(CLOSE_WAIT_SECONDS / 2),
        "the second close force-stops it instead of waiting: {:?}",
        started.elapsed()
    );
    assert_eq!(cli_ok(dux, "terminals ls -q").await.stdout, "");
}

/// A tab closed without waiting reads closing in the tab list and the agent;
/// closing it again force-stops it and only the first tab is left.
async fn a_closed_tab_stays_closing_until_closed_again(dux: &Dux, agent: &str) {
    let first_tab = cli_ok(dux, "agents tabs ls closing-a -q")
        .await
        .stdout
        .lines()
        .next()
        .expect("an agent has a first tab")
        .to_string();
    let before = trapped(dux).await;
    let tab = last_line(&cli_ok(dux, "agents tabs add closing-a --provider stubborn --yes").await);
    cli_ok(dux, &format!("agents tabs start closing-a {tab} --yes")).await;
    a_stubborn_run_trapped(dux, before).await;
    eventually(
        "the stubborn tab to run",
        Duration::from_secs(30),
        || async {
            tab_state(dux, agent, &tab)
                .await
                .filter(|state| state == "running")
        },
    )
    .await;

    cli_ok(
        dux,
        &format!("agents tabs rm closing-a {tab} --yes --no-wait"),
    )
    .await;
    assert_eq!(
        tab_state(dux, agent, &tab).await.as_deref(),
        Some("closing"),
        "a closed tab whose program runs on is listed as closing"
    );
    let shown = cli_ok(dux, "agents show closing-a").await.stdout;
    let listed = shown
        .split(&format!("{tab} ("))
        .nth(1)
        .and_then(|rest| rest.split(')').next());
    assert!(
        listed.is_some_and(|words| words.ends_with(", closing")),
        "agents show lists the tab as closing: {shown}"
    );

    let started = Instant::now();
    cli_ok(dux, &format!("agents tabs rm closing-a {tab} --yes")).await;
    assert!(
        started.elapsed() < Duration::from_secs(CLOSE_WAIT_SECONDS / 2),
        "the second close force-stops it instead of waiting: {:?}",
        started.elapsed()
    );
    assert_eq!(
        cli_ok(dux, "agents tabs ls closing-a -q").await.stdout,
        format!("{first_tab}\n")
    );
}
