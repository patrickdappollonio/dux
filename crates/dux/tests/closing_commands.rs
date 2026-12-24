//! `dux terminals rm` and `dux agents tabs rm` of programs that ignore the
//! signals a close sends, against a real dux served in this process: a close
//! dux had to force-stop at the end of its wait, and a second rm of one still
//! closing, which force-stops it at once, both did what was asked.

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use support::{Run, dux, serve};

/// The file each stubborn program adds a line to once it ignores the signals.
const READY: &str = "ready";

/// A shell that ignores the signals a close sends and then says so in `ready`.
fn stubborn(ready: &Path) -> String {
    format!(
        "trap '' TERM HUP INT; echo trapped >> '{}'; while :; do sleep 1; done",
        ready.display()
    )
}

/// How many stubborn programs have set their trap so far.
fn trapped(root: &Path) -> usize {
    std::fs::read_to_string(root.join(READY)).map_or(0, |text| text.lines().count())
}

/// Run `start`, which starts one stubborn program, and wait until that program
/// has set its trap, so a close cannot reach it before it ignores the signal.
fn started_and_trapped(root: &Path, start: impl FnOnce() -> Run) -> Run {
    let count = trapped(root) + 1;
    let run = start();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let trapped = trapped(root);
        if trapped >= count {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "only {trapped} of {count} stubborn programs set their trap within 30 seconds: {}{}",
            run.stdout(),
            run.stderr()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn last_line(run: &Run) -> String {
    run.stdout().lines().last().unwrap_or_default().to_string()
}

fn ok(run: Run) -> Run {
    assert_eq!(run.code(), 0, "{}{}", run.stdout(), run.stderr());
    run
}

#[test]
fn removing_a_program_that_ignores_its_close_succeeds_both_ways() {
    let scratch = support::scratch_home("closing", "stubborn");
    let root = scratch.path().to_path_buf();
    let stubborn = stubborn(&root.join(READY));
    // SAFETY: this binary runs this one test, and the serve that reads the
    // environment starts after this; libtest's own thread only waits for it.
    unsafe { std::env::set_var("HOME", &root) };
    let folder = root.join("work");
    std::fs::create_dir_all(&folder).expect("make the agent's folder");
    std::fs::write(
        root.join("config.toml"),
        format!(
            "shutdown_timeout_seconds = 3\n\n\
             [providers.claude]\ncommand = \"sh\"\nargs = [\"-c\", \"{stubborn}\"]\n\n\
             [terminal]\ncommand = \"sh\"\nargs = [\"-c\", \"{stubborn}\"]\n\n\
             [server]\ntailscale = \"no\"\nshutdown_timeout_seconds = 3\n"
        ),
    )
    .unwrap();
    let serving = serve(&root);

    agent_tabs_removed(&root, &folder);
    terminals_removed(&root);

    serving.stop();
}

/// A tab closed and waited for until dux force-stopped it, and a tab closed
/// without waiting and then removed again while it was still closing.
fn agent_tabs_removed(root: &Path, folder: &Path) {
    let folder = folder.to_str().expect("a UTF-8 path");
    started_and_trapped(root, || {
        ok(dux(
            root,
            &[
                "agents",
                "add",
                "--standalone",
                folder,
                "--name",
                "stub",
                "--yes",
            ],
            "",
        ))
    });
    let add_tab = || ok(dux(root, &["agents", "tabs", "add", "stub", "--yes"], ""));

    let tab = last_line(&started_and_trapped(root, add_tab));
    ok(dux(
        root,
        &["agents", "tabs", "rm", "stub", &tab, "--yes"],
        "",
    ));

    let tab = last_line(&started_and_trapped(root, add_tab));
    ok(dux(
        root,
        &["agents", "tabs", "rm", "stub", &tab, "--yes", "--no-wait"],
        "",
    ));
    let listed = ok(dux(root, &["agents", "tabs", "ls", "stub"], "")).stdout();
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with(tab.as_str()) && line.contains("closing")),
        "test premise: the tab is still closing: {listed}"
    );
    ok(dux(
        root,
        &["agents", "tabs", "rm", "stub", &tab, "--yes"],
        "",
    ));
}

/// The same two removals of a standalone terminal.
fn terminals_removed(root: &Path) {
    let add_terminal = || ok(dux(root, &["terminals", "add", "--yes"], ""));

    let terminal = last_line(&started_and_trapped(root, add_terminal));
    ok(dux(root, &["terminals", "rm", &terminal, "--yes"], ""));

    let terminal = last_line(&started_and_trapped(root, add_terminal));
    ok(dux(
        root,
        &["terminals", "rm", &terminal, "--yes", "--no-wait"],
        "",
    ));
    let listed = ok(dux(root, &["terminals", "ls"], "")).stdout();
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with(terminal.as_str()) && line.contains("closing")),
        "test premise: the terminal is still closing: {listed}"
    );
    ok(dux(root, &["terminals", "rm", &terminal, "--yes"], ""));
}
