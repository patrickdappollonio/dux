//! `dux terminals rm` and `dux agents tabs rm` of programs that ignore the
//! signals a close sends, against a real dux served in this process: a close
//! dux had to force-stop at the end of its wait, and a second rm of one still
//! closing, which force-stops it at once, both did what was asked.

mod support;

use std::path::Path;

use support::{Run, dux, serve};

/// A shell that ignores the signals a close sends.
const STUBBORN: &str = "trap '' TERM HUP INT; while :; do sleep 1; done";

fn last_line(run: &Run) -> String {
    run.stdout().lines().last().unwrap_or_default().to_string()
}

fn ok(run: Run) -> Run {
    assert_eq!(run.code(), 0, "{}{}", run.stdout(), run.stderr());
    run
}

#[test]
fn removing_a_program_that_ignores_its_close_succeeds_both_ways() {
    let root = support::home("closing", "stubborn");
    // SAFETY: this binary runs this one test, and the serve that reads the
    // environment starts after this; libtest's own thread only waits for it.
    unsafe { std::env::set_var("HOME", &root) };
    let folder = root.join("work");
    std::fs::create_dir_all(&folder).expect("make the agent's folder");
    std::fs::write(
        root.join("config.toml"),
        format!(
            "shutdown_timeout_seconds = 3\n\n\
             [providers.claude]\ncommand = \"sh\"\nargs = [\"-c\", \"{STUBBORN}\"]\n\n\
             [terminal]\ncommand = \"sh\"\nargs = [\"-c\", \"{STUBBORN}\"]\n\n\
             [server]\ntailscale = \"no\"\n"
        ),
    )
    .unwrap();
    serve(&root);

    agent_tabs_removed(&root, &folder);
    terminals_removed(&root);

    let _ = std::fs::remove_dir_all(&root);
}

/// A tab closed and waited for until dux force-stopped it, and a tab closed
/// without waiting and then removed again while it was still closing.
fn agent_tabs_removed(root: &Path, folder: &Path) {
    ok(dux(
        root,
        &[
            "agents",
            "add",
            "--standalone",
            folder.to_str().expect("a UTF-8 path"),
            "--name",
            "stub",
            "--yes",
        ],
        "",
    ));

    let tab = last_line(&ok(dux(
        root,
        &["agents", "tabs", "add", "stub", "--yes"],
        "",
    )));
    ok(dux(
        root,
        &["agents", "tabs", "rm", "stub", &tab, "--yes"],
        "",
    ));

    let tab = last_line(&ok(dux(
        root,
        &["agents", "tabs", "add", "stub", "--yes"],
        "",
    )));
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
    let terminal = last_line(&ok(dux(root, &["terminals", "add", "--yes"], "")));
    ok(dux(root, &["terminals", "rm", &terminal, "--yes"], ""));

    let terminal = last_line(&ok(dux(root, &["terminals", "add", "--yes"], "")));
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
