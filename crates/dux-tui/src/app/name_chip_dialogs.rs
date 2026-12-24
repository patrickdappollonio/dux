//! Every name a dialog shows is the name chip, rendered rather than reasoned
//! about.
//!
//! Each test opens one dialog with distinctive names, renders the whole app
//! into a test backend, and asserts that every cell of every occurrence of each
//! name carries the dialog body's colors swapped (`overlay_bg` on `text_fg`) with no
//! bold, that the chip is padded by one chip-colored cell on each side, and that
//! no straight quote is left around it.

use crate::numeric::usize_to_u16_wrapping;
use ratatui::buffer::Buffer;
use ratatui::style::{Modifier, Style};

use super::test_support::{default_bindings, render_at, screen, test_app};
use super::*;

const WIDTH: u16 = 120;
const HEIGHT: u16 = 40;

fn render(app: &mut App) -> Buffer {
    render_at(app, WIDTH, HEIGHT)
}

/// Give the fixture app `count` agents in one project and return that
/// project's id: the project confirmations count agents live at paint time,
/// so a fixture's number has to be real rather than written into the prompt.
fn project_with_agents(app: &mut App, count: usize) -> String {
    let template = app.engine.sessions[0].clone();
    let project_id = template
        .project_id()
        .expect("the fixture agent belongs to a project")
        .to_string();
    for n in 1..count {
        let mut extra = template.clone();
        extra.id = format!("{}-extra-{n}", template.id);
        app.engine.sessions.push(extra);
    }
    project_id
}

/// Every place `name` appears on screen, as (x, y) of its first character.
/// Names in these tests are ASCII, so one character is one cell.
fn occurrences(buf: &Buffer, name: &str) -> Vec<(u16, u16)> {
    let chars: Vec<String> = name.chars().map(|c| c.to_string()).collect();
    let len = usize_to_u16_wrapping(chars.len());
    let mut hits = Vec::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width.saturating_sub(len - 1) {
            if (0..len).all(|i| buf[(x + i, y)].symbol() == chars[usize::from(i)]) {
                hits.push((x, y));
            }
        }
    }
    hits
}

/// Assert `name` is on screen and every occurrence of it is a padded chip with
/// no quotes around it.
fn assert_chipped(app: &App, buf: &Buffer, name: &str) {
    assert_chipped_as(buf, name, app.theme.name_style());
}

/// The chip a name gets inside hint text, the quiet words under a dialog's
/// body.
fn hint_chip(app: &App) -> Style {
    Style::default()
        .fg(app.theme.overlay_bg)
        .bg(app.theme.hint_desc_fg)
}

/// [`assert_chipped`] for a name in quiet or dimmed words: `chip` is the exact
/// chip that sentence draws, and the full-strength chip does not pass for it.
fn assert_chipped_as(buf: &Buffer, name: &str, chip: Style) {
    let hits = occurrences(buf, name);
    let shown = screen(buf);
    assert!(!hits.is_empty(), "{name:?} is not on screen:\n{shown}");
    let len = usize_to_u16_wrapping(name.chars().count());
    for (x, y) in hits {
        for cx in x..x + len {
            let cell = &buf[(cx, y)];
            assert_eq!(
                (Some(cell.fg), Some(cell.bg)),
                (chip.fg, chip.bg),
                "{name:?} at ({x},{y}) is not in the chip colors at column {cx}:\n{shown}"
            );
            assert!(
                !cell.modifier.contains(Modifier::BOLD),
                "{name:?} at ({x},{y}) is still bold:\n{shown}"
            );
        }
        for pad in [x.checked_sub(1), Some(x + len)].into_iter().flatten() {
            if pad >= buf.area.width {
                continue;
            }
            let cell = &buf[(pad, y)];
            assert_eq!(
                (cell.symbol(), cell.bg),
                (" ", chip.bg.expect("a chip names its background")),
                "{name:?} at ({x},{y}) has no chip padding at column {pad}:\n{shown}"
            );
        }
        for outside in [x.checked_sub(2), Some(x + len + 1)].into_iter().flatten() {
            if outside < buf.area.width {
                assert_ne!(
                    buf[(outside, y)].symbol(),
                    "\"",
                    "{name:?} at ({x},{y}) is still quoted:\n{shown}"
                );
            }
        }
    }
    assert!(
        !shown.contains(&format!("\"{name}\"")),
        "{name:?} is still quoted somewhere:\n{shown}"
    );
}

/// The words inside the dialog titled `title`: every row between its titled
/// top edge and its bottom edge, cut to the columns inside its frame and
/// joined with single spaces, so a wrapped sentence reads as one.
fn dialog_text(buf: &Buffer, title: &str) -> String {
    let edge = format!("\u{256d}{title}");
    let edge: Vec<String> = edge.chars().map(|c| c.to_string()).collect();
    let len = usize_to_u16_wrapping(edge.len());
    let cell = |x: u16, y: u16| buf[(x, y)].symbol().to_string();
    let (top, left) = (0..buf.area.height)
        .find_map(|y| {
            (0..buf.area.width.saturating_sub(len))
                .find(|&x| (0..len).all(|i| cell(x + i, y) == edge[usize::from(i)]))
                .map(|x| (y, x))
        })
        .unwrap_or_else(|| panic!("no dialog titled {title:?}:\n{}", screen(buf)));
    let right = (left + 1..buf.area.width)
        .find(|&x| cell(x, top) == "\u{256e}")
        .expect("the dialog's top-right corner");
    let bottom = (top + 1..buf.area.height)
        .find(|&y| cell(left, y) == "\u{2570}")
        .expect("the dialog's bottom-left corner");
    (top + 1..bottom)
        .map(|y| (left + 1..right).map(|x| cell(x, y)).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn open(app: &mut App, prompt: PromptState) -> Buffer {
    app.prompt = prompt;
    render(app)
}

#[test]
fn the_detach_dialog_chips_the_agent() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmDetachAgent {
            attached: Vec::new(),
            session_id: "s1".to_string(),
            label: "feat-detach".to_string(),
            grace_seconds: 30,
            live_tabs: 2,
            focus: ConfirmFocus::Cancel,
        },
    );
    assert_chipped(&app, &buf, "feat-detach");
    assert!(
        screen(&buf).contains("tabs stop together."),
        "{}",
        screen(&buf)
    );
}

#[test]
fn the_recreate_dialog_chips_the_path_the_branches_and_the_provider() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmRecreateWorkingCopy {
            session_id: "s1".to_string(),
            worktree_path: std::path::PathBuf::from("/srv/wt/repo/feat-rc"),
            branch_name: "feat-rc".to_string(),
            source_branch: "trunk-rc".to_string(),
            conversation_resumes: true,
            running_tabs: dux_core::working_copy::RunningTabs {
                follows: Vec::new(),
                restartable: vec!["gemini".to_string()],
                left_running: Vec::new(),
            },
            restart_offer: Vec::new(),
            restart_tabs: false,
            focus: RecreateWorkingCopyFocus::Cancel,
            attached: Vec::new(),
        },
    );
    assert_chipped(&app, &buf, "/srv/wt/repo/feat-rc");
    assert_chipped(&app, &buf, "origin/feat-rc");
    assert_chipped(&app, &buf, "trunk-rc");
    assert_chipped(&app, &buf, "Gemini");
    // The sentence ends where the body ends: nothing is clipped by the frame.
    assert!(screen(&buf).contains("recreated copy."), "{}", screen(&buf));
}

#[test]
fn the_checkout_default_branch_dialog_chips_the_project_and_its_base() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmCheckoutDefaultBranch {
            project_id: "p1".to_string(),
            project_name: "proj-co".to_string(),
            stored_base: Some("base-co".to_string()),
            focus: ConfirmFocus::Cancel,
            return_to: None,
        },
    );
    assert_chipped(&app, &buf, "proj-co");
    assert_chipped(&app, &buf, "base-co");
}

/// The delete-project dialog says, per agent worktree the cascade removes, how
/// many uncommitted files go with it in the agent delete dialog's words: muted
/// while git is asked, in the loss colour with the agent chipped once it
/// answered, and nothing for a clean worktree.
#[test]
fn the_delete_project_dialog_counts_the_uncommitted_files_per_worktree() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    answered(
        &mut app,
        &project_id,
        dux_core::project_prose::ProjectWorktrees::default(),
    );
    let entry = |id: &str, label: &str, answer| crate::app::ProjectWorktreeFiles {
        session_id: id.to_string(),
        agent_label: label.to_string(),
        answer,
    };
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-del".to_string(),
            agent_count: 2,
            focus: ConfirmFocus::Cancel,
            return_to: None,
            worktree_files: vec![
                entry("s1", "dirty-duck", Some(Ok(3))),
                entry("s2", "clean-duck", Some(Ok(0))),
                entry(
                    "s3",
                    "stuck-duck",
                    Some(Err("git timed out".to_string().into())),
                ),
                entry("s4", "slow-duck", None),
            ],
        },
    );
    let text = dialog_text(&buf, "Delete Project");
    assert!(
        text.contains("3 files in dirty-duck aren't committed and will be deleted."),
        "{text}"
    );
    assert!(
        text.contains(
            "dux could not look for uncommitted files in stuck-duck (git timed out); \
             check it before deleting it."
        ),
        "{text}"
    );
    assert!(
        text.contains("Looking for uncommitted files in slow-duck \u{2026}"),
        "{text}"
    );
    assert!(!text.contains("in clean-duck"), "{text}");
    assert_chipped_on_row(&app, &buf, "3 files in", "dirty-duck");
    let warning = occurrences(&buf, "3 files in")[0];
    assert_eq!(
        buf[warning].fg,
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );
    let looking = occurrences(&buf, "Looking for")[0];
    assert_eq!(buf[looking].fg, app.theme.hint_desc_fg, "{}", screen(&buf));
}

/// Once git has answered, the delete-project dialog lists the worktrees that
/// go and those that stay under headings in the caution colour, and says what
/// is lost, files and commits, in the loss colour, which differs from it.
#[test]
fn the_delete_project_dialog_lists_what_goes_and_stays_and_reds_what_is_lost() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    in_managed_worktree(&mut app, 0, "/wt/proj-del/goes-duck");
    in_persons_worktree(&mut app, 1, &project_id, "/elsewhere/mine-duck");
    let gone = app.engine.sessions[0].id.clone();
    let asked_for = app.project_delete_question(&project_id);
    app.project_delete_worktrees = Some(crate::app::ProjectDeleteLook {
        project_id: project_id.clone(),
        asked_for,
        worktrees: dux_core::project_prose::ProjectWorktrees {
            removed: vec!["/wt/proj-del/goes-duck".to_string()],
            persons: vec!["/elsewhere/mine-duck".to_string()],
            ..Default::default()
        },
        lost_commits: vec![dux_core::branch_history::AgentLostCommits {
            session_id: gone.clone(),
            agent: "goes-duck".to_string(),
            branches: vec!["goes-duck".to_string()],
            lost: Ok(dux_core::git::UnpushedCommits {
                count: 4,
                has_remote_refs: true,
            }),
        }],
    });
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-del".to_string(),
            agent_count: 2,
            focus: ConfirmFocus::Cancel,
            return_to: None,
            worktree_files: vec![crate::app::ProjectWorktreeFiles {
                session_id: gone,
                agent_label: "goes-duck".to_string(),
                answer: Some(Ok(2)),
            }],
        },
    );
    let flat = dialog_text(&buf, "Delete Project");
    for words in [
        "This deletes proj-del and its 2 agents from dux.",
        "Deleted: goes-duck Kept: /elsewhere/mine-duck , which you made",
        "2 files in goes-duck aren't committed and will be deleted.",
        "4 commits in goes-duck are on no branch that stays and on no remote, and will be \
         deleted.",
    ] {
        assert!(flat.contains(words), "{words:?} in {flat}");
    }
    assert!(!flat.contains("Asking git"), "{flat}");
    let fg = |words: &str| buf[occurrences(&buf, words)[0]].fg;
    assert_eq!(fg("Deleted:"), app.theme.warning_fg, "{}", screen(&buf));
    assert_eq!(fg("Kept:"), app.theme.warning_fg, "{}", screen(&buf));
    assert_eq!(
        fg("2 files in"),
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );
    assert_eq!(
        fg("4 commits in"),
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );
    assert_ne!(app.theme.button_danger_border, app.theme.warning_fg);
    assert_chipped(&app, &buf, "goes-duck");
}

/// An agent that joins the project while the dialog is open is asked about:
/// the dialog asks git again, and an answer about the agents as they were is
/// not shown as the answer about them now.
#[test]
fn the_delete_project_dialog_asks_git_again_when_its_agents_change() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 1);
    let project = app
        .engine
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
        .expect("the fixture's project");
    app.confirm_delete_project(&project, None);
    let first = app.project_delete_asked.clone().expect("asked as it opens");
    app.project_delete_worktrees = Some(crate::app::ProjectDeleteLook {
        project_id: project_id.clone(),
        asked_for: first.1.clone(),
        worktrees: dux_core::project_prose::ProjectWorktrees::default(),
        lost_commits: Vec::new(),
    });
    assert!(app.project_delete_look(&project_id).is_some());

    project_with_agents(&mut app, 2);
    app.drain_project_worktree_files();

    let again = app.project_delete_asked.clone().expect("asked again");
    assert_eq!(again.1, app.project_delete_question(&project_id));
    assert_ne!(again.1, first.1);
    assert!(app.project_delete_look(&project_id).is_none());
}

/// An agent whose own delete starts while the dialog is open changes what the
/// project delete does with its branches: the dialog asks git again, and the
/// answer about the delete as it was is not shown as the answer about it now.
#[test]
fn the_delete_project_dialog_asks_git_again_when_an_agents_own_delete_starts() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    in_managed_worktree(&mut app, 1, "/wt/proj-del/two");
    let project = app
        .engine
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
        .expect("the fixture's project");
    app.confirm_delete_project(&project, None);
    let first = app.project_delete_asked.clone().expect("asked as it opens");
    app.project_delete_worktrees = Some(crate::app::ProjectDeleteLook {
        project_id: project_id.clone(),
        asked_for: first.1.clone(),
        worktrees: dux_core::project_prose::ProjectWorktrees::default(),
        lost_commits: Vec::new(),
    });
    assert!(app.project_delete_look(&project_id).is_some());

    let agent = app.engine.sessions[0].id.clone();
    let keep = dux_core::branch_history::BranchDeleteRequest {
        current: dux_core::branch_history::BoxAnswer::Keep,
        others: dux_core::branch_history::BoxAnswer::Keep,
        offered: Vec::new(),
    };
    let outcome = app.engine.begin_delete_session_full(
        &agent,
        dux_core::engine::WorktreeOnDelete::Remove,
        &keep,
        dux_core::engine::FolderOnDelete::Unasked,
    );
    assert!(
        matches!(
            outcome,
            dux_core::engine::BeginDeleteSessionOutcome::Checking { .. }
        ),
        "{outcome:?}"
    );
    app.drain_project_worktree_files();

    let again = app.project_delete_asked.clone().expect("asked again");
    assert_ne!(again.1, first.1);
    assert!(app.project_delete_look(&project_id).is_none());
}

/// The fixture app's agent on branch `a`, forked from `r`, which only `a`
/// and `r` hold, beside agent `session-2` of project `project-2`, which is
/// another repository at `other`, in a worktree of it; answers `other`.
fn an_agent_beside_another_projects_agent(
    app: &mut App,
    root: &std::path::Path,
) -> std::path::PathBuf {
    use super::test_support::run_git;
    let commit = |dir: &std::path::Path, message: &str| {
        run_git(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                message,
            ],
        );
    };
    let project = app.engine.projects[0].clone();
    let repo = std::path::PathBuf::from(&project.path);
    let (r, a) = (root.join("w-r"), root.join("w-a"));
    commit(&repo, "init");
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "r", r.to_str().unwrap()],
    );
    commit(&r, "only on r and a");
    run_git(
        &repo,
        &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap(), "r"],
    );
    if let Some(managed) = app.engine.sessions[0].workspace.as_managed_mut() {
        managed.worktree_path = a.to_string_lossy().to_string();
        managed.branch_name = "a".to_string();
        managed.initial_branch = "a".to_string();
    }
    let (other, theirs) = (root.join("other"), root.join("w-theirs"));
    std::fs::create_dir_all(&other).unwrap();
    run_git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "init");
    run_git(
        &other,
        &["worktree", "add", "-q", "-b", "t", theirs.to_str().unwrap()],
    );
    let mut second = project.clone();
    second.id = "project-2".to_string();
    second.path = other.to_string_lossy().to_string();
    app.engine.projects.push(second);
    let mut theirs_agent = app.engine.sessions[0].clone();
    theirs_agent.id = "session-2".to_string();
    theirs_agent.slot_tab_id = "session-2-slot".to_string();
    if let Some(managed) = theirs_agent.workspace.as_managed_mut() {
        managed.project_id = "project-2".to_string();
        managed.project_path = Some(other.to_string_lossy().to_string());
        managed.worktree_path = theirs.to_string_lossy().to_string();
        managed.branch_name = "t".to_string();
        managed.initial_branch = "t".to_string();
    }
    app.engine.sessions.push(theirs_agent);
    other
}

/// An agent's delete in a checkout dux learned is another project's
/// repository stays out of the question the dialog compares, but the count
/// itself is asked about every deletion: once that checkout has become a
/// worktree of the project's repository, the deletion, which has not settled
/// its branches, leaves the count of the project's agent open.
#[test]
fn the_delete_project_dialog_counts_a_deletion_its_question_leaves_out() {
    use super::test_support::{run_git, run_git_output};
    let mut app = test_app(default_bindings());
    let tmp = tempfile::tempdir().expect("tempdir");
    let project = app.engine.projects[0].clone();
    let repo = std::path::PathBuf::from(&project.path);
    let agent = app.engine.sessions[0].id.clone();
    let other = an_agent_beside_another_projects_agent(&mut app, tmp.path());
    let before = app.project_delete_question(&project.id);
    let outcome = app.engine.begin_delete_session_full(
        "session-2",
        dux_core::engine::WorktreeOnDelete::Remove,
        &dux_core::branch_history::BranchDeleteRequest::unasked(),
        dux_core::engine::FolderOnDelete::Unasked,
    );
    assert!(
        matches!(
            outcome,
            dux_core::engine::BeginDeleteSessionOutcome::Checking { .. }
        ),
        "{outcome:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while app.project_delete_question(&project.id) != before {
        assert!(
            std::time::Instant::now() < deadline,
            "dux never learned the deletion is in another repository"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::fs::remove_dir_all(&other).unwrap();
    run_git(
        &repo,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    assert_eq!(
        run_git_output(
            &other,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"]
        ),
        run_git_output(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"]
        ),
    );

    app.confirm_delete_project(&project, None);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while app.project_delete_worktrees.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "git never answered: {:?}",
            app.project_delete_failed
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.drain_project_delete_worktrees();
    }

    let look = app.project_delete_worktrees.as_ref().unwrap();
    let lost: Vec<_> = look
        .lost_commits
        .iter()
        .map(|lost| {
            (
                lost.session_id.as_str(),
                lost.lost.as_ref().map(|lost| lost.count),
            )
        })
        .collect();
    assert!(
        matches!(lost.as_slice(), [(id, Err(_))] if *id == agent),
        "{lost:?}"
    );
}

/// Open the Delete Project dialog of `project_id` with git's look at it
/// replaced by one that answers through the sender returned.
fn open_asking(
    app: &mut App,
    project_id: &str,
) -> std::sync::mpsc::Sender<crate::app::ProjectDeleteLook> {
    let project = app
        .engine
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
        .expect("the fixture's project");
    app.confirm_delete_project(&project, None);
    let (look, answer) = std::sync::mpsc::channel();
    app.project_delete_worktrees_rx = Some(answer);
    app.project_delete_worktrees = None;
    look
}

/// While git is still asked, the dialog says it is asking about worktrees and
/// commits, names no worktree from its own records, and takes no confirm.
#[test]
fn the_delete_project_dialog_takes_no_confirm_before_git_answers() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    in_persons_worktree(&mut app, 1, &project_id, "/elsewhere/repo-mine");
    let _look = open_asking(&mut app, &project_id);

    let flat = dialog_text(&render(&mut app), "Delete Project");
    assert!(
        flat.contains(
            "Asking git which worktrees this delete removes and which commits go with them"
        ),
        "{flat}"
    );
    assert!(
        !flat.contains("Kept:") && !flat.contains("Deleted:"),
        "{flat}"
    );

    app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);
    app.drain_project_delete_worktrees();

    assert!(
        matches!(app.prompt, PromptState::ConfirmDeleteProject { .. }),
        "{:?}",
        app.prompt
    );
    assert_eq!(app.engine.sessions.len(), 2, "nothing is deleted");
    assert_eq!(app.engine.projects.len(), 1, "nothing is deleted");
    assert!(
        app.status.text().starts_with("dux is still asking git"),
        "{}",
        app.status.text()
    );
}

/// A look at git that ends without an answer is said, and the dialog's button
/// asks again instead of deleting.
#[test]
fn a_delete_project_dialog_whose_look_failed_says_so_and_asks_again() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 1);
    drop(open_asking(&mut app, &project_id));
    app.drain_project_delete_worktrees();

    let flat = dialog_text(&render(&mut app), "Delete Project");
    assert!(
        flat.contains(
            "dux could not ask git which worktrees this delete removes and which commits go with \
             them. Its thread stopped before it answered."
        ),
        "{flat}"
    );
    assert!(flat.contains("Ask again"), "{flat}");

    app.resolve_confirm_delete_project(ConfirmAnswer::Confirm);

    assert!(
        matches!(app.prompt, PromptState::ConfirmDeleteProject { .. }),
        "{:?}",
        app.prompt
    );
    assert_eq!(app.engine.projects.len(), 1, "nothing is deleted");
    assert!(app.project_delete_failed.is_none(), "asked again");
    assert!(app.project_delete_worktrees_rx.is_some(), "asked again");
}

/// Git has answered the Delete Project dialog of `project_id` with `worktrees`
/// and no commits lost.
fn answered(app: &mut App, project_id: &str, worktrees: dux_core::project_prose::ProjectWorktrees) {
    app.project_delete_worktrees = Some(crate::app::ProjectDeleteLook {
        project_id: project_id.to_string(),
        asked_for: app.project_delete_question(project_id),
        worktrees,
        lost_commits: Vec::new(),
    });
}

/// Agent `index` of the fixture runs in a worktree the person made at `path`.
fn in_persons_worktree(app: &mut App, index: usize, project_id: &str, path: &str) {
    app.engine.sessions[index].workspace =
        dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
            project_id: project_id.to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "mine".to_string(),
            initial_branch: "mine".to_string(),
            worktree_path: path.to_string(),
        });
}

/// Agent `index` of the fixture runs in a worktree dux made at `path`.
fn in_managed_worktree(app: &mut App, index: usize, path: &str) {
    if let Some(managed) = app.engine.sessions[index].workspace.as_managed_mut() {
        managed.worktree_path = path.to_string();
    }
}

/// An agent of the project that runs in a worktree the person made is not
/// counted among the worktrees the delete removes, and the body names the
/// person's own worktree as staying.
#[test]
fn the_delete_project_dialog_keeps_the_persons_own_worktree_out_of_the_count() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 3);
    in_managed_worktree(&mut app, 1, "/wt/proj-del/two");
    in_persons_worktree(&mut app, 2, &project_id, "/elsewhere/repo-mine");
    let records = dux_core::project_prose::ProjectWorktrees::of(&app.engine.sessions, &project_id);
    answered(&mut app, &project_id, records);
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-del".to_string(),
            agent_count: 3,
            focus: ConfirmFocus::Cancel,
            return_to: None,
            worktree_files: Vec::new(),
        },
    );
    let flat = dialog_text(&buf, "Delete Project");
    for words in [
        "This deletes proj-del and its 3 agents from dux.",
        "The source checkout is kept.",
        "Kept: /elsewhere/repo-mine , which you made",
    ] {
        assert!(flat.contains(words), "{words:?} in {flat}");
    }
    assert_chipped(&app, &buf, "/elsewhere/repo-mine");
}

/// A worktree dux made with one of the person's inside it stays through the
/// delete: the dialog removes no worktree, names that one as kept, and has no
/// line saying its files will be deleted.
#[test]
fn the_delete_project_dialog_keeps_a_worktree_holding_the_persons_own() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    in_managed_worktree(&mut app, 0, "/wt/proj-del/outer");
    in_persons_worktree(&mut app, 1, &project_id, "/wt/proj-del/outer/mine");
    let project = app
        .engine
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
        .expect("the fixture's project");
    app.confirm_delete_project(&project, None);
    let records = dux_core::project_prose::ProjectWorktrees::of(&app.engine.sessions, &project_id);
    answered(&mut app, &project_id, records);
    app.drain_project_worktree_files();
    let PromptState::ConfirmDeleteProject { worktree_files, .. } = &app.prompt else {
        panic!("the dialog is open");
    };
    assert!(
        worktree_files.is_empty(),
        "no worktree's uncommitted files are said to go: {worktree_files:?}"
    );
    let buf = render(&mut app);
    let flat = dialog_text(&buf, "Delete Project");
    for words in [
        "and its 2 agents from dux.",
        "Kept: /wt/proj-del/outer/mine , which you made",
        "/wt/proj-del/outer , which holds one you made",
    ] {
        assert!(flat.contains(words), "{words:?} in {flat}");
    }
    assert!(!flat.contains("on disk"), "{flat}");
    assert!(!flat.contains("Deleted:"), "{flat}");
}

/// Deleting an agent in a worktree the person made offers no worktree box and
/// no branch box, and says the worktree and its branch both stay, naming each.
#[test]
fn the_delete_dialog_of_an_agent_in_the_persons_worktree_says_both_stay() {
    let mut app = test_app(default_bindings());
    let project_id = app.engine.sessions[0]
        .project_id()
        .expect("the fixture agent belongs to a project")
        .to_string();
    app.engine.sessions[0].workspace =
        dux_core::model::AgentWorkspace::External(dux_core::model::ExternalWorkspace {
            project_id,
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: "my-own-branch".to_string(),
            initial_branch: "my-own-branch".to_string(),
            worktree_path: "/elsewhere/repo-mine".to_string(),
        });

    app.confirm_delete_selected_session();
    let PromptState::ConfirmDeleteAgent { target, .. } = &app.prompt else {
        panic!("the delete dialog opens, got {:?}", app.prompt);
    };
    assert!(!target.offers_worktree_checkbox());
    assert_eq!(target.folder_answer(), None);
    let buf = render(&mut app);
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains("This removes dux's record of the agent only."),
        "{text}"
    );
    assert!(
        text.contains(
            "Its worktree /elsewhere/repo-mine and its branch my-own-branch stay as they are: \
             you made them, and dux never removes either."
        ),
        "{text}"
    );
    assert!(!text.contains("[ ]") && !text.contains("[x]"), "{text}");
    assert_chipped_on_row_as(
        &buf,
        "Its worktree",
        "/elsewhere/repo-mine",
        hint_chip(&app),
    );
    assert_chipped_on_row_as(&buf, "stay as they are", "my-own-branch", hint_chip(&app));
    assert!(matches!(
        app.overlay_layout.active,
        OverlayMouseLayout::ConfirmDeleteAgent {
            checkbox: None,
            branch_checkbox: None,
            other_branches_checkbox: None,
            ..
        }
    ));
}

/// The delete-project dialog prints the core body (the browser's words),
/// chips the project, names the cascade, and publishes a Cancel / Delete pair
/// whose Delete is the Danger kind.
#[test]
fn the_delete_project_dialog_chips_the_project_and_names_the_cascade() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 2);
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-del".to_string(),
            agent_count: 2,
            focus: ConfirmFocus::Cancel,
            return_to: None,
            worktree_files: Vec::new(),
        },
    );
    assert_chipped(&app, &buf, "proj-del");
    let flat = dialog_text(&buf, "Delete Project");
    for words in [
        "This deletes proj-del and its 2 agents from dux. This is irreversible. The source \
         checkout is kept.",
        "Cancel",
        "Delete",
    ] {
        assert!(flat.contains(words), "{words:?} missing:\n{}", screen(&buf));
    }
    let OverlayMouseLayout::ConfirmDeleteProject {
        cancel_button,
        confirm_button,
    } = app.overlay_layout.active
    else {
        panic!("the dialog must publish its buttons for the mouse");
    };
    // Delete is destructive: focused, it does not paint like the focused Cancel.
    let focused_cancel = buf[(cancel_button.x, cancel_button.y)].style();
    let PromptState::ConfirmDeleteProject { focus, .. } = &mut app.prompt else {
        unreachable!("the prompt is still open");
    };
    *focus = ConfirmFocus::Confirm;
    let buf = render(&mut app);
    assert_ne!(
        buf[(confirm_button.x, confirm_button.y)].style(),
        focused_cancel,
        "Delete must be the Danger kind"
    );
}

#[test]
fn the_remove_project_dialog_chips_the_project_and_keeps_the_worktrees() {
    let mut app = test_app(default_bindings());
    let project_id = project_with_agents(&mut app, 1);
    let buf = open(
        &mut app,
        PromptState::ConfirmRemoveProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-rm".to_string(),
            agent_count: 1,
            orphaned: true,
            focus: ConfirmFocus::Cancel,
            return_to: None,
        },
    );
    assert_chipped(&app, &buf, "proj-rm");
    let flat = dialog_text(&buf, "Remove Project");
    for words in [
        "This removes proj-rm and deletes its 1 agent from dux. Worktrees on disk are kept.",
        "Remove",
    ] {
        assert!(flat.contains(words), "{words:?} missing:\n{}", screen(&buf));
    }
    assert!(matches!(
        app.overlay_layout.active,
        OverlayMouseLayout::ConfirmRemoveProject { .. }
    ));
}

/// A name with spaces in it is one chip: at every width the dialog can be
/// drawn at, the whole name sits on one row between its two pads, whatever
/// the wrap does to the words around it.
#[test]
fn a_multi_word_name_is_never_split_across_rows() {
    for width in 24..=90u16 {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ConfirmCheckoutDefaultBranch {
            project_id: "p1".to_string(),
            project_name: "My Cool Project".to_string(),
            stored_base: Some("base-co".to_string()),
            focus: ConfirmFocus::Cancel,
            return_to: None,
        };
        let buf = render_at(&mut app, width, HEIGHT);
        assert_chipped(&app, &buf, "My Cool Project");

        // A fixed-size dialog, whose body the renderer wraps at paint time. Its
        // body is a share of the screen, so below this width the chip is wider
        // than a whole row and has to be cut, which no wrapper can avoid.
        if width < 44 {
            continue;
        }
        app.prompt = PromptState::ConfirmDeleteTerminal {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            whole_row: None,
            terminal_id: "t1".to_string(),
            terminal_label: "My Cool Terminal".to_string(),
            foreground_cmd: Some("vim".to_string()),
            focus: ConfirmFocus::Cancel,
        };
        let buf = render_at(&mut app, width, HEIGHT);
        assert_chipped(&app, &buf, "My Cool Terminal");
    }
}

#[test]
fn the_delete_terminal_dialog_chips_the_terminal() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteTerminal {
            on_closing: dux_core::engine::OnClosing::Leave,
            attached: Vec::new(),
            whole_row: None,
            terminal_id: "t1".to_string(),
            terminal_label: "term-dt".to_string(),
            foreground_cmd: Some("vim".to_string()),
            focus: ConfirmFocus::Cancel,
        },
    );
    assert_chipped(&app, &buf, "term-dt");
}

/// Whether the confirm button the dialog published paints, focused, unlike
/// the focused Cancel: the Danger kind.
fn confirm_is_danger(app: &mut App, focus_confirm: impl FnOnce(&mut PromptState)) -> bool {
    let buf = render(app);
    let (cancel, confirm) = match app.overlay_layout.active {
        OverlayMouseLayout::ConfirmDeleteTerminal {
            cancel_button,
            delete_button,
        } => (cancel_button, delete_button),
        OverlayMouseLayout::ConfirmCloseTab {
            cancel_button,
            confirm_button,
        } => (cancel_button, confirm_button),
        _ => panic!("the dialog must publish its buttons for the mouse"),
    };
    let focused_cancel = buf[(cancel.x, cancel.y)].style();
    focus_confirm(&mut app.prompt);
    let buf = render(app);
    buf[(confirm.x, confirm.y)].style() != focused_cancel
}

/// The force-stop dialogs of a closing terminal, a row of closing terminals
/// and a closing tab chip what they name, say what the force-stop does beyond
/// the close, and confirm with the Danger kind.
#[test]
fn the_force_stop_dialogs_chip_their_names_and_confirm_as_danger() {
    let mut app = test_app(default_bindings());
    let terminal = PromptState::ConfirmDeleteTerminal {
        on_closing: dux_core::engine::OnClosing::ForceStop,
        attached: Vec::new(),
        whole_row: None,
        terminal_id: "t1".to_string(),
        terminal_label: "term-fs".to_string(),
        foreground_cmd: None,
        focus: ConfirmFocus::Cancel,
    };
    let buf = open(&mut app, terminal);
    assert_chipped(&app, &buf, "term-fs");
    let text = dialog_text(&buf, "Force-Stop Terminal");
    assert!(text.contains("Force-stop terminal term-fs"), "{text}");
    assert!(text.contains("It is already closing."), "{text}");
    assert!(confirm_is_danger(&mut app, |prompt| {
        if let PromptState::ConfirmDeleteTerminal { focus, .. } = prompt {
            *focus = ConfirmFocus::Confirm;
        }
    }));

    let session_id = app.engine.sessions[0].id.clone();
    let agent = app.engine.sessions[0].display_label();
    let tab = PromptState::ConfirmCloseTab {
        on_closing: dux_core::engine::OnClosing::ForceStop,
        attached: Vec::new(),
        session_id,
        tab_id: "no-such-tab".to_string(),
        provider_label: "Prov-fs".to_string(),
        promoted_label: None,
        on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
        focus: ConfirmFocus::Cancel,
    };
    let buf = open(&mut app, tab);
    assert_chipped(&app, &buf, "Prov-fs");
    let text = dialog_text(&buf, "Force-Stop Tab");
    assert!(
        text.contains(&format!("Force-stop the Prov-fs tab on {agent}")),
        "{text}"
    );
    assert!(text.contains("It is already closing."), "{text}");
    assert!(confirm_is_danger(&mut app, |prompt| {
        if let PromptState::ConfirmCloseTab { focus, .. } = prompt {
            *focus = ConfirmFocus::Confirm;
        }
    }));
}

#[test]
fn the_close_and_stop_tab_dialogs_chip_the_provider_the_agent_and_the_successor() {
    let mut app = test_app(default_bindings());
    let session_id = app.engine.sessions[0].id.clone();
    let agent = app.engine.sessions[0].display_label();
    let close = PromptState::ConfirmCloseTab {
        on_closing: dux_core::engine::OnClosing::Leave,
        attached: Vec::new(),
        session_id: session_id.clone(),
        tab_id: "no-such-tab".to_string(),
        provider_label: "Prov-ct".to_string(),
        promoted_label: Some("Next-ct".to_string()),
        on_close: dux_core::conversation::ConversationOnClose::CliHistoryOnly,
        focus: ConfirmFocus::Cancel,
    };
    let stop = PromptState::ConfirmStopTab {
        session_id,
        tab_id: "no-such-tab".to_string(),
        provider_label: "Prov-st".to_string(),
        last_running: false,
        focus: ConfirmFocus::Cancel,
        attached: Vec::new(),
    };
    let chip = app.theme.name_style();
    for (prompt, provider) in [(close, "Prov-ct"), (stop, "Prov-st")] {
        let buf = open(&mut app, prompt);
        assert_chipped(&app, &buf, provider);
        if provider == "Prov-ct" {
            assert_chipped(&app, &buf, "Next-ct");
        }
        // The agent's name also labels its sidebar row behind the overlay, so
        // only the occurrence inside the dialog is asked about.
        let dialog_row = occurrences(&buf, provider)[0].1;
        let in_dialog: Vec<_> = occurrences(&buf, &agent)
            .into_iter()
            .filter(|(_, y)| *y == dialog_row)
            .collect();
        assert!(!in_dialog.is_empty(), "{}", screen(&buf));
        for (x, y) in in_dialog {
            assert_eq!(
                (Some(buf[(x, y)].fg), Some(buf[(x, y)].bg)),
                (chip.fg, chip.bg),
                "{}",
                screen(&buf)
            );
        }
    }
}

fn delete_agent_prompt(
    target: DeleteAgentTarget,
    worktree: dux_core::engine::WorktreeOnDelete,
) -> PromptState {
    PromptState::ConfirmDeleteAgent {
        offer: crate::app::DeleteBranchOffer::Pending,
        attached: Vec::new(),
        session_id: "s1".to_string(),
        agent_label: "launch-at-login".to_string(),
        target,
        focus: DeleteAgentFocus::Cancel,
        delete_worktree: worktree == dux_core::engine::WorktreeOnDelete::Remove,
        delete_branch: Some(true),
        delete_other_branches: None,
    }
}

/// Deleting an agent a browser is watching leaves the dialog open: it names
/// who as chips (the device, the tab and the agent), its confirm becomes
/// Delete anyway with Cancel focused, and the override deletes the agent.
#[test]
fn a_refused_agent_delete_names_who_is_attached_and_offers_to_delete_anyway() {
    let mut app = test_app(default_bindings());
    let agent = app.engine.sessions[0].id.clone();
    let tab = app.engine.sessions[0].slot_tab_id().to_string();
    app.engine.attachments.register(
        "browser-tab",
        dux_core::attachments::ConnectionFacts {
            surface: dux_core::attachments::Surface::Browser,
            device: Some(
                "Mozilla/5.0 (X11; Linux x86_64; rv:126.0) Gecko/20100101 Firefox/126.0"
                    .to_string(),
            ),
            address: Some("10.0.0.7".parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        },
        None,
    );
    crate::app::test_support::lose_a_driver(
        &app,
        "browser-tab",
        dux_core::attachments::Target {
            kind: dux_core::attachments::TargetKind::Tab,
            id: tab,
            agent: Some(agent.clone()),
        },
    );
    app.confirm_delete_selected_session();

    app.resolve_confirm_delete_agent(ConfirmAnswer::Confirm);

    let PromptState::ConfirmDeleteAgent { focus, .. } = &app.prompt else {
        panic!("the delete dialog stays open, got {:?}", app.prompt);
    };
    assert_eq!(*focus, DeleteAgentFocus::Cancel);
    let buf = render(&mut app);
    assert_chipped(&app, &buf, "Firefox on Linux");
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains("at 10.0.0.7 (unverified), lost its connection while in tab"),
        "{text}"
    );
    assert!(text.contains("Delete anyway"), "{text}");
    assert!(app.engine.sessions.iter().any(|s| s.id == agent));

    // Somebody the dialog did not show is in the way since: the override is
    // refused again, naming both, with focus back on Cancel.
    app.engine.attachments.register(
        "second-browser",
        dux_core::attachments::ConnectionFacts {
            surface: dux_core::attachments::Surface::Browser,
            device: Some("Safari".to_string()),
            address: Some("10.0.0.8".parse().unwrap()),
            verified: false,
            events: true,
            browser: None,
        },
        None,
    );
    crate::app::test_support::lose_a_driver(
        &app,
        "second-browser",
        dux_core::attachments::Target {
            kind: dux_core::attachments::TargetKind::Tab,
            id: app.engine.sessions[0].slot_tab_id().to_string(),
            agent: Some(agent.clone()),
        },
    );
    if let PromptState::ConfirmDeleteAgent { focus, .. } = &mut app.prompt {
        *focus = DeleteAgentFocus::Delete;
    }
    app.resolve_confirm_delete_agent(ConfirmAnswer::Confirm);
    let PromptState::ConfirmDeleteAgent {
        focus, attached, ..
    } = &app.prompt
    else {
        panic!("the override is refused again, got {:?}", app.prompt);
    };
    assert_eq!(attached.len(), 2);
    assert_eq!(*focus, DeleteAgentFocus::Cancel);
    assert!(app.engine.sessions.iter().any(|s| s.id == agent));

    app.resolve_confirm_delete_agent(ConfirmAnswer::Confirm);

    assert!(matches!(app.prompt, PromptState::None));
    assert!(
        !app.engine.sessions.iter().any(|s| s.id == agent),
        "the override deletes the agent"
    );
}

/// A double click on Delete never goes ahead over who the refusal named: the
/// second click arrives before the override has been drawn, so it lands on
/// nothing. The override takes a fresh press on the button once it is on
/// screen.
#[test]
fn a_double_click_on_a_refused_delete_never_presses_the_override() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let mut app = test_app(default_bindings());
    let agent = app.engine.sessions[0].id.clone();
    let tab = app.engine.sessions[0].slot_tab_id().to_string();
    crate::app::test_support::lost_while_looking_from_a_browser(&app, &tab, &agent);
    app.confirm_delete_selected_session();
    let click = |app: &mut App, rect: ratatui::layout::Rect| {
        let (column, row) = (rect.x + rect.width / 2, rect.y + rect.height / 2);
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            app.handle_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: crossterm::event::KeyModifiers::NONE,
            });
        }
    };
    let delete_button = |app: &App| match app.overlay_layout.active {
        OverlayMouseLayout::ConfirmDeleteAgent { delete_button, .. } => delete_button,
        _ => panic!("the delete dialog publishes its buttons"),
    };

    render(&mut app);
    let first = delete_button(&app);
    // Both halves of the double click in one input batch, no frame between.
    click(&mut app, first);
    click(&mut app, first);

    assert!(
        app.engine.sessions.iter().any(|s| s.id == agent),
        "the second click must not go ahead"
    );
    assert!(!app.prompt.attached().is_empty(), "{:?}", app.prompt);

    render(&mut app);
    let drawn = delete_button(&app);
    click(&mut app, drawn);
    assert!(
        !app.engine.sessions.iter().any(|s| s.id == agent),
        "a fresh press on the drawn override goes ahead"
    );
}

/// Quitting with a browser in the way names it as a chip under a lead that is
/// true of it, and the confirm says it quits anyway. A device typing in it and
/// one that lost its connection are listed apart, each under its own lead.
#[test]
fn the_quit_dialog_names_who_is_attached_and_offers_to_quit_anyway() {
    const USING: &str = "Someone else is using this right now. Going ahead cuts them off:";
    const LOST: &str = "Someone was using this until their connection dropped a moment ago";
    let mut app = test_app(default_bindings());
    let agent = app.engine.sessions[0].id.clone();
    let tab = app.engine.sessions[0].slot_tab_id().to_string();
    crate::app::test_support::lost_while_looking_from_a_browser(&app, &tab, &agent);
    assert!(!app.begin_quit(), "asks first");

    let buf = render(&mut app);
    assert_chipped(&app, &buf, "Firefox");
    let text = dialog_text(&buf, "Quit dux");
    assert!(text.contains(LOST), "{text}");
    assert!(!text.contains(USING), "nobody listed is typing: {text}");
    assert!(text.contains("Quit anyway"), "{text}");

    let mut typing = app.prompt.attached()[0].clone();
    typing.driving = true;
    typing.device = Some("Safari".to_string());
    let mut both = app.prompt.attached().to_vec();
    both.push(typing);
    app.prompt.name_attached(both);
    let buf = render(&mut app);
    let text = dialog_text(&buf, "Quit dux");
    let (using, lost) = (text.find(USING), text.find(LOST));
    assert!(using.is_some() && lost.is_some(), "{text}");
    let typing_line = text.find("typing in").expect("the typing device");
    assert!(
        using < Some(typing_line) && Some(typing_line) < lost,
        "the typing device sits under its own lead: {text}"
    );
}

#[test]
fn the_delete_agent_dialog_chips_the_agent_and_every_branch_it_names() {
    use dux_core::branch_history::{BranchOffer, BranchOrigin, OfferedBranch};
    let mut app = test_app(default_bindings());
    let offered = |name: &str, origin| OfferedBranch {
        name: name.to_string(),
        oid: "a".repeat(40),
        origin,
    };
    let counted = |count| {
        Ok(dux_core::git::UnpushedCommits {
            count,
            has_remote_refs: true,
        })
    };
    let mut prompt = delete_agent_prompt(
        DeleteAgentTarget::Managed {
            branch_name: "now-br".to_string(),
            worktree_shared: false,
        },
        dux_core::engine::WorktreeOnDelete::Remove,
    );
    if let PromptState::ConfirmDeleteAgent { offer, .. } = &mut prompt {
        *offer = crate::app::DeleteBranchOffer::answered(BranchOffer {
            current_name: String::new(),
            current: Some(offered("now-br", BranchOrigin::Dux)),
            current_unpushed: counted(2),
            others: vec![offered("born-br", BranchOrigin::Before)],
            others_unpushed: counted(0),
            both_unpushed: counted(2),
            newly_seen: Vec::new(),
            uncommitted_files: Ok(0),
            protected: Vec::new(),
        });
    }
    let buf = open(&mut app, prompt);
    assert_chipped(&app, &buf, "launch-at-login");
    // Named in the first box AND in the line saying what deleting it loses.
    assert_chipped(&app, &buf, "now-br");
    assert!(screen(&buf).contains("loses 2 commits"), "{}", screen(&buf));
    assert!(occurrences(&buf, "now-br").len() >= 2, "{}", screen(&buf));
    // Named in the second box AND in the warning under it.
    assert_chipped(&app, &buf, "born-br");
    assert!(occurrences(&buf, "born-br").len() >= 2, "{}", screen(&buf));
    assert!(screen(&buf).contains("Delete"), "{}", screen(&buf));
}

/// A landed offer with nothing unpushed and `files` as the worktree's answer.
fn offer_with_files(
    files: dux_core::delete_agent_prose::UncommittedAnswer,
) -> crate::app::DeleteBranchOffer {
    use dux_core::branch_history::{BranchOffer, BranchOrigin, OfferedBranch};
    let counted = Ok(dux_core::git::UnpushedCommits {
        count: 0,
        has_remote_refs: true,
    });
    crate::app::DeleteBranchOffer::answered(BranchOffer {
        current_name: "now-br".to_string(),
        current: Some(OfferedBranch {
            name: "now-br".to_string(),
            oid: "a".repeat(40),
            origin: BranchOrigin::Dux,
        }),
        current_unpushed: counted.clone(),
        others: Vec::new(),
        others_unpushed: counted.clone(),
        both_unpushed: counted,
        newly_seen: Vec::new(),
        protected: Vec::new(),
        uncommitted_files: files,
    })
}

/// The delete dialog for a managed agent, its worktree box as `worktree`
/// says, with `offer` as what git answered, painted.
fn delete_dialog_with(
    app: &mut App,
    worktree: dux_core::engine::WorktreeOnDelete,
    offer: crate::app::DeleteBranchOffer,
) -> Buffer {
    let mut prompt = delete_agent_prompt(
        DeleteAgentTarget::Managed {
            branch_name: "now-br".to_string(),
            worktree_shared: false,
        },
        worktree,
    );
    if let PromptState::ConfirmDeleteAgent { offer: slot, .. } = &mut prompt {
        *slot = offer;
    }
    open(app, prompt)
}

/// A ticked worktree box says how many uncommitted files go with the
/// worktree, in the loss colour and chipping the agent, as it says the
/// worktree's changes are lost; nothing is said for
/// a clean worktree or while the worktree box is unticked.
#[test]
fn the_delete_agent_dialog_counts_the_uncommitted_files_only_when_the_worktree_goes() {
    use dux_core::engine::WorktreeOnDelete::{Keep, Remove};
    let mut app = test_app(default_bindings());

    let buf = delete_dialog_with(&mut app, Remove, offer_with_files(Ok(3)));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains("3 files in launch-at-login aren't committed and will be deleted."),
        "{text}"
    );
    let row = occurrences(&buf, "3 files in")
        .first()
        .copied()
        .expect("the warning is on screen");
    assert_eq!(
        buf[row].fg,
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );
    assert_chipped_on_row(&app, &buf, "3 files in", "launch-at-login");
    let lost = occurrences(&buf, "All uncommitted and unpushed")[0];
    assert_eq!(
        buf[lost].fg,
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );

    let buf = delete_dialog_with(&mut app, Remove, offer_with_files(Ok(1)));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains("1 file in launch-at-login isn't committed and will be deleted."),
        "{text}"
    );

    let buf = delete_dialog_with(&mut app, Remove, offer_with_files(Ok(0)));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(!text.contains("committed and will be deleted"), "{text}");
    assert!(!text.contains("uncommitted files"), "{text}");

    let buf = delete_dialog_with(&mut app, Keep, offer_with_files(Ok(3)));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(!text.contains("committed and will be deleted"), "{text}");
}

/// While git is asked the ticked worktree box says so; a look that failed,
/// alone or with the whole check, says so in the loss colour rather than
/// reading as a clean worktree; and an unticked box says nothing.
#[test]
fn the_delete_agent_dialog_says_when_it_is_still_looking_or_could_not_look() {
    use crate::app::DeleteBranchOffer::{Failed, Pending};
    use dux_core::engine::WorktreeOnDelete::{Keep, Remove};
    let mut app = test_app(default_bindings());

    let failed = offer_with_files(Err("fatal: not a git repository".to_string().into()));
    let buf = delete_dialog_with(&mut app, Remove, failed);
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains(
            "dux could not look for uncommitted files in launch-at-login \
             (fatal: not a git repository); check it before deleting it."
        ),
        "{text}"
    );
    let row = occurrences(&buf, "dux could not look")
        .first()
        .copied()
        .expect("the failure is on screen");
    assert_eq!(
        buf[row].fg,
        app.theme.button_danger_border,
        "{}",
        screen(&buf)
    );

    let buf = delete_dialog_with(&mut app, Remove, Failed("git could not be run".to_string()));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(
        text.contains(
            "dux could not look for uncommitted files in launch-at-login (git could not be run)"
        ),
        "{text}"
    );

    let buf = delete_dialog_with(&mut app, Remove, Pending);
    let text = dialog_text(&buf, "Delete Agent");
    // The chip's padding cell stands between the name and the ellipsis.
    assert!(
        text.contains("Looking for uncommitted files in launch-at-login \u{2026}"),
        "{text}"
    );
    let buf = delete_dialog_with(&mut app, Keep, Pending);
    let text = dialog_text(&buf, "Delete Agent");
    assert!(!text.contains("uncommitted files"), "{text}");
}

#[test]
fn the_standalone_delete_dialog_chips_the_agent_and_its_folder() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        delete_agent_prompt(
            DeleteAgentTarget::Folder {
                folder_label: "~/notes-sa".to_string(),
                created: None,
            },
            dux_core::engine::WorktreeOnDelete::Keep,
        ),
    );
    assert_chipped(&app, &buf, "launch-at-login");
    assert_chipped_as(&buf, "~/notes-sa", hint_chip(&app));
}

/// A folder dux created is offered for deletion in a ticked box naming it as
/// a chip, with how many files go with it while the box is ticked.
#[test]
fn the_delete_dialog_offers_the_folder_dux_created_and_its_file_count() {
    let mut app = test_app(default_bindings());
    let prompt = |delete, count| {
        delete_agent_prompt(
            DeleteAgentTarget::Folder {
                folder_label: "~/dux/agents/talk-to-me".to_string(),
                created: Some(crate::app::CreatedFolderBox {
                    delete,
                    files: Some(dux_core::agent_folders::FolderFiles::Counted { count }),
                    shared_with: None,
                }),
            },
            dux_core::engine::WorktreeOnDelete::Keep,
        )
    };
    let buf = open(&mut app, prompt(true, 7));
    assert_chipped(&app, &buf, "~/dux/agents/talk-to-me");
    let text = dialog_text(&buf, "Delete Agent");
    assert!(text.contains("[x] Also delete its folder"), "{text}");
    assert!(
        text.contains("The folder holds 7 files. They will be deleted with it."),
        "{text}"
    );
    assert!(!text.contains("left untouched"), "{text}");
    assert!(matches!(
        app.overlay_layout.active,
        OverlayMouseLayout::ConfirmDeleteAgent {
            checkbox: Some(crate::app::OverlayCheckbox {
                id: crate::app::OverlayCheckboxId::DeleteAgentFolder,
                ..
            }),
            ..
        }
    ));
    let buf = open(&mut app, prompt(false, 7));
    let text = dialog_text(&buf, "Delete Agent");
    assert!(text.contains("[ ] Also delete its folder"), "{text}");
    assert!(!text.contains("The folder holds"), "{text}");
}

/// A folder dux created that another agent uses has no box: the dialog says
/// it stays and names that agent, and the delete asks to keep it.
#[test]
fn the_delete_dialog_says_a_folder_another_agent_uses_stays() {
    let mut app = test_app(default_bindings());
    let prompt = delete_agent_prompt(
        DeleteAgentTarget::Folder {
            folder_label: "~/dux/agents/talk-to-me".to_string(),
            created: Some(crate::app::CreatedFolderBox {
                delete: true,
                files: Some(dux_core::agent_folders::FolderFiles::Counted { count: 7 }),
                shared_with: Some("second-look".to_string()),
            }),
        },
        dux_core::engine::WorktreeOnDelete::Keep,
    );
    let buf = open(&mut app, prompt);
    let text = dialog_text(&buf, "Delete Agent");
    assert!(!text.contains("Also delete its folder"), "{text}");
    assert!(!text.contains("The folder holds"), "{text}");
    assert!(text.contains("also uses it."), "{text}");
    assert_chipped_as(&buf, "~/dux/agents/talk-to-me", hint_chip(&app));
    assert_chipped_as(&buf, "second-look", hint_chip(&app));
    assert!(matches!(
        app.overlay_layout.active,
        OverlayMouseLayout::ConfirmDeleteAgent { checkbox: None, .. }
    ));
    let PromptState::ConfirmDeleteAgent { target, .. } = &app.prompt else {
        panic!("the delete dialog is open");
    };
    assert_eq!(target.folder_answer(), Some(false));
}

/// A dialog that said the folder stays because another agent uses it keeps
/// the folder, even when that agent is gone by the time the delete is confirmed.
#[test]
fn a_folder_the_dialog_said_stays_stays_after_the_other_agent_is_gone() {
    let mut app = test_app(default_bindings());
    let root = tempfile::tempdir().expect("tempdir");
    let created =
        dux_core::agent_folders::create_agent_folder(root.path(), "talk-to-me").expect("create");
    std::fs::write(created.path.join("notes.md"), "x").expect("seed");
    let folder = created.path.to_string_lossy().into_owned();
    let session = &mut app.engine.sessions[0];
    session.workspace = dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
        folder_path: folder.clone(),
        origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
    });
    let id = session.id.clone();
    let mut other = app.engine.sessions[0].clone();
    other.id = "second-look".to_string();
    other.workspace =
        dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace::chosen(folder));
    app.engine.sessions.push(other);

    app.confirm_delete_selected_session();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        app.drain_folder_files();
        let PromptState::ConfirmDeleteAgent { target, .. } = &app.prompt else {
            panic!("the delete dialog is open, got {:?}", app.prompt);
        };
        if !target.offers_folder_checkbox() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the dialog never learned of the other agent"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    app.engine.sessions.retain(|s| s.id != "second-look");
    app.resolve_confirm_delete_agent(ConfirmAnswer::Confirm);
    assert!(!app.engine.sessions.iter().any(|s| s.id == id));
    // The delete's final says what became of the folder: one dux goes on to
    // delete reads "is deleted once the agent has stopped".
    super::test_support::drain_until_with_timeout(
        &mut app,
        "the delete's final",
        std::time::Duration::from_secs(10),
        |app| app.status.text().contains("Deleted"),
    );
    let said = app.status.text().clone();
    assert!(said.contains("was kept"), "{said}");
    assert!(
        created.path.join("notes.md").exists(),
        "the dialog said the folder stays"
    );
}

/// Confirming the dialog with its folder box ticked deletes the folder dux
/// created; unticked, the folder stays.
#[test]
fn confirming_with_the_folder_box_deletes_the_folder_dux_created() {
    for delete in [true, false] {
        let mut app = test_app(default_bindings());
        let root = tempfile::tempdir().expect("tempdir");
        let created = dux_core::agent_folders::create_agent_folder(root.path(), "talk-to-me")
            .expect("create");
        std::fs::write(created.path.join("notes.md"), "x").expect("seed");
        let session = &mut app.engine.sessions[0];
        session.workspace =
            dux_core::model::AgentWorkspace::Folder(dux_core::model::FolderWorkspace {
                folder_path: created.path.to_string_lossy().into_owned(),
                origin: dux_core::model::FolderOrigin::CreatedByDux(created.identity),
            });
        let id = session.id.clone();
        app.confirm_delete_selected_session();
        let PromptState::ConfirmDeleteAgent { target, focus, .. } = &mut app.prompt else {
            panic!("the delete dialog opens, got {:?}", app.prompt);
        };
        assert_eq!(target.folder_answer(), Some(true), "ticked when it opens");
        if !delete {
            *focus = DeleteAgentFocus::FolderCheckbox;
            app.handle_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char(' '),
                crossterm::event::KeyModifiers::NONE,
            ))
            .expect("key");
        }
        app.resolve_confirm_delete_agent(ConfirmAnswer::Confirm);
        assert!(!app.engine.sessions.iter().any(|s| s.id == id));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while delete && created.path.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the folder was never deleted"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !delete {
            super::test_support::drain_until_with_timeout(
                &mut app,
                "the delete's final",
                std::time::Duration::from_secs(10),
                |app| app.status.text().contains("Deleted"),
            );
            let said = app.status.text().clone();
            assert!(said.contains("was kept"), "{said}");
            assert!(
                created.path.join("notes.md").exists(),
                "an unticked box keeps the folder"
            );
        }
    }
}

/// A folder the user chose has no box, so a click or a key cannot tick one.
#[test]
fn the_delete_dialog_offers_no_box_for_a_folder_the_user_chose() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        delete_agent_prompt(
            DeleteAgentTarget::Folder {
                folder_label: "~/notes-sa".to_string(),
                created: None,
            },
            dux_core::engine::WorktreeOnDelete::Keep,
        ),
    );
    let text = dialog_text(&buf, "Delete Agent");
    assert!(!text.contains("Also delete its folder"), "{text}");
    assert!(matches!(
        app.overlay_layout.active,
        OverlayMouseLayout::ConfirmDeleteAgent { checkbox: None, .. }
    ));
}

#[test]
fn the_discard_dialog_chips_the_file() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmDiscardFile {
            file_path: "src/discard-me.rs".to_string(),
            kind: dux_core::model::ChangedFileKind::File,
            plain_folder: false,
            fate: crate::app::DiscardFileFate::Restore,
            focus: ConfirmFocus::Cancel,
        },
    );
    assert_chipped(&app, &buf, "src/discard-me.rs");
}

#[test]
fn the_initial_commit_dialog_chips_the_path() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmCreateInitialCommit {
            path: "/srv/empty-repo".to_string(),
            name: "empty-repo".to_string(),
            focus: ConfirmFocus::Cancel,
        },
    );
    assert_chipped(&app, &buf, "/srv/empty-repo");
}

#[test]
fn the_init_repo_dialog_chips_the_path_and_every_seeded_candidate() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfirmInitRepo {
            path: "/srv/plain-dir".to_string(),
            name: "plain-dir".to_string(),
            candidates: vec!["node_modules/".to_string(), ".env".to_string()],
            focus: ConfirmFocus::Cancel,
            return_prompt: Box::new(PromptState::None),
        },
    );
    assert_chipped(&app, &buf, "/srv/plain-dir");
    assert_chipped_as(&buf, "node_modules/", hint_chip(&app));
    assert_chipped_as(&buf, ".env", hint_chip(&app));
}

#[test]
fn the_non_default_branch_dialog_chips_both_branches_the_note_and_the_checkbox() {
    let mut app = test_app(default_bindings());
    let project_path = app.engine.projects[0].path.clone();
    let buf = open(
        &mut app,
        PromptState::ConfirmNonDefaultBranch {
            add: PendingProjectAdd {
                path: project_path,
                name: "demo".to_string(),
            },
            current_branch: "topic-nd".to_string(),
            kind: dux_core::worker::BranchWarningKind::Known {
                default_branch: "main-nd".to_string(),
            },
            focus: ConfirmNonDefaultBranchFocus::Cancel,
            checkout_default: false,
        },
    );
    // Once in the warning, once in the worktree note.
    assert_chipped(&app, &buf, "topic-nd");
    assert!(occurrences(&buf, "topic-nd").len() >= 2, "{}", screen(&buf));
    // Once in the warning, once in the checkbox label.
    assert_chipped(&app, &buf, "main-nd");
    assert!(occurrences(&buf, "main-nd").len() >= 2, "{}", screen(&buf));
}

/// The warning's sentences are dux-core's, shared with the web word for word;
/// the terminal UI breaks their rows exactly where it always has.
#[test]
fn the_non_default_branch_dialog_keeps_its_line_breaks() {
    let rows_of = |kind: dux_core::worker::BranchWarningKind| {
        let mut app = test_app(default_bindings());
        let project_path = app.engine.projects[0].path.clone();
        let buf = open(
            &mut app,
            PromptState::ConfirmNonDefaultBranch {
                add: PendingProjectAdd {
                    path: project_path,
                    name: "demo".to_string(),
                },
                current_branch: "topic".to_string(),
                kind,
                focus: ConfirmNonDefaultBranchFocus::Cancel,
                checkout_default: false,
            },
        );
        screen(&buf).lines().map(str::to_string).collect::<Vec<_>>()
    };
    // A body row as the dialog paints it: the text right after the frame's
    // left edge, then nothing but padding up to its right edge.
    let is_row = |row: &str, text: &str| {
        row.split('│')
            .any(|cell| cell.trim_end() == text && (text.is_empty() || cell.starts_with(text)))
    };
    let contains_in_order = |rows: &[String], want: &[&str]| {
        let start = rows
            .iter()
            .position(|row| is_row(row, want[0]))
            .unwrap_or_else(|| panic!("no row {:?} in:\n{}", want[0], rows.join("\n")));
        for (offset, text) in want.iter().enumerate() {
            assert!(
                is_row(&rows[start + offset], text),
                "row {} should read {text:?}:\n{}",
                start + offset,
                rows.join("\n")
            );
        }
    };

    let known = rows_of(dux_core::worker::BranchWarningKind::Known {
        default_branch: "main".to_string(),
    });
    contains_in_order(
        &known,
        &[
            " This repository is on branch  topic , but the",
            " remote default branch is  main .",
            "",
            " New worktrees will branch from  topic .",
        ],
    );

    let heuristic = rows_of(dux_core::worker::BranchWarningKind::Heuristic);
    contains_in_order(
        &heuristic,
        &[
            " This repository is on branch  topic ,",
            " which doesn't appear to be the main branch.",
            "",
            " New worktrees will branch from  topic .",
            "",
            " Dux can't confidently identify this repo's default",
            " branch, so it won't change branches for you.",
        ],
    );
}

/// The dialog sizes itself to its body, so the height must be the rows the
/// wrapper actually produces: an estimate that counts characters instead of
/// whole words and whole chips comes up short and clips the last sentence.
#[test]
fn the_non_default_branch_dialog_is_as_tall_as_its_wrapped_body() {
    let gap_to_buttons = |buf: &Buffer, width: u16| {
        let shown = screen(buf);
        let rows: Vec<&str> = shown.lines().collect();
        let last = rows
            .iter()
            .position(|row| row.contains("you."))
            .unwrap_or_else(|| panic!("at width {width} the last sentence is clipped:\n{shown}"));
        let cancel = rows
            .iter()
            .position(|row| row.contains("Cancel"))
            .expect("the Cancel button");
        cancel.checked_sub(last)
    };
    let prompt = |app: &App| PromptState::ConfirmNonDefaultBranch {
        add: PendingProjectAdd {
            path: app.engine.projects[0].path.clone(),
            name: "demo".to_string(),
        },
        current_branch: "My Topic Branch".to_string(),
        kind: dux_core::worker::BranchWarningKind::Heuristic,
        focus: ConfirmNonDefaultBranchFocus::Cancel,
        checkout_default: false,
    };
    // Wide enough that nothing wraps: the gap every narrower drawing must keep.
    let mut app = test_app(default_bindings());
    app.prompt = prompt(&app);
    let unwrapped = gap_to_buttons(&render_at(&mut app, 160, HEIGHT), 160);
    for width in 30..=90u16 {
        let mut app = test_app(default_bindings());
        app.prompt = prompt(&app);
        let buf = render_at(&mut app, width, HEIGHT);
        assert_eq!(
            occurrences(&buf, "My Topic Branch").len(),
            2,
            "at width {width} the branch must be whole in the warning and the note:\n{}",
            screen(&buf)
        );
        // The body's last row sits exactly as far above the buttons as it
        // does unwrapped: an estimate that is too short clips the sentence,
        // one that is too tall leaves a blank band.
        assert_eq!(
            gap_to_buttons(&buf, width),
            unwrapped,
            "at width {width} the body is not exactly as tall as its wrapped rows:\n{}",
            screen(&buf)
        );
    }
}

#[test]
fn the_use_existing_branch_dialog_chips_the_branch() {
    let mut app = test_app(default_bindings());
    let request = CreateAgentRequest::NewProject {
        project: app.engine.projects[0].clone(),
        custom_name: Some("exists-ub".to_string()),
        use_existing_branch: false,
        pull_before_create: false,
        copy_uncommitted_changes: false,
        cloned: None,
    };
    let buf = open(
        &mut app,
        PromptState::ConfirmUseExistingBranch {
            request,
            branch_name: "exists-ub".to_string(),
            location: crate::git::BranchLocation::Local,
            focus: ConfirmFocus::Cancel,
        },
    );
    assert_chipped(&app, &buf, "exists-ub");
}

/// [`assert_chipped`] for a name that also appears unchipped elsewhere on
/// screen (a picker row, a path it is part of): only its occurrences on rows
/// that also carry `row_marker` are asked about.
fn assert_chipped_on_row(app: &App, buf: &Buffer, row_marker: &str, name: &str) {
    assert_chipped_on_row_as(buf, row_marker, name, app.theme.name_style());
}

/// [`assert_chipped_on_row`] for a name in quiet or dimmed words: `chip` is
/// the exact chip that sentence draws.
fn assert_chipped_on_row_as(buf: &Buffer, row_marker: &str, name: &str, chip: Style) {
    let shown = screen(buf);
    let marked_rows: Vec<u16> = shown
        .lines()
        .enumerate()
        .filter(|(_, row)| row.contains(row_marker))
        .map(|(y, _)| usize_to_u16_wrapping(y))
        .collect();
    assert!(
        !marked_rows.is_empty(),
        "no row carries {row_marker:?}:\n{shown}"
    );
    let hits: Vec<(u16, u16)> = occurrences(buf, name)
        .into_iter()
        .filter(|(_, y)| marked_rows.contains(y))
        .collect();
    assert!(
        !hits.is_empty(),
        "{name:?} is not on the {row_marker:?} row:\n{shown}"
    );
    let len = usize_to_u16_wrapping(name.chars().count());
    for (x, y) in hits {
        for cx in x..x + len {
            let cell = &buf[(cx, y)];
            assert_eq!(
                (Some(cell.fg), Some(cell.bg)),
                (chip.fg, chip.bg),
                "{name:?} at ({x},{y}) is not in the chip colors:\n{shown}"
            );
        }
        for pad in [x.checked_sub(1), Some(x + len)].into_iter().flatten() {
            assert_eq!(
                (buf[(pad, y)].symbol(), buf[(pad, y)].bg),
                (" ", chip.bg.expect("a chip names its background")),
                "{name:?} at ({x},{y}) has no chip padding:\n{shown}"
            );
        }
    }
    assert!(
        !shown.contains(&format!("\"{name}\"")),
        "{name:?} is still quoted:\n{shown}"
    );
}

#[test]
fn the_delete_worktree_dialog_chips_the_worktree_its_path_and_its_branch() {
    let mut app = test_app(default_bindings());
    let mut project = app.engine.projects[0].clone();
    project.name = "proj-dw".to_string();
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteWorktree(Box::new(ConfirmDeleteWorktreePrompt {
            previous: ManageWorktreesPrompt {
                return_to: None,
                project: project.clone(),
                entries: Vec::new(),
                others: Vec::new(),
                leftovers: Vec::new(),
                loading: false,
                selected: None,
                error: None,
            },
            project,
            path: std::path::PathBuf::from("/srv/wt/free-dw"),
            label: "br-dw".to_string(),
            branch: Some("br-dw".to_string()),
            maker: dux_core::worktree_manager::ManagerMaker::Dux,
            dirty: dux_core::worktree_manager::DirtyState::Dirty { files: None },
            delete_branch: true,
            focus: DeleteWorktreeFocus::Cancel,
        })),
    );
    // The question, the branch sentence and the checkbox all name it.
    assert_chipped(&app, &buf, "br-dw");
    assert!(occurrences(&buf, "br-dw").len() >= 3, "{}", screen(&buf));
    assert_chipped(&app, &buf, "/srv/wt/free-dw");
}

/// The worktree removal says what it destroys in the loss colour, as the
/// web's callout does, and that dux could not check for changes in the caution
/// colour; a worktree whose maker dux cannot tell is all loss.
#[test]
fn the_delete_worktree_dialog_reds_what_it_destroys_and_yellows_a_caution() {
    use dux_core::worktree_manager::{DirtyState, ManagerMaker};
    let mut app = test_app(default_bindings());
    let project = app.engine.projects[0].clone();
    let (warning, danger) = (app.theme.warning_fg, app.theme.button_danger_border);
    let mut prompt = |maker, dirty| {
        open(
            &mut app,
            PromptState::ConfirmDeleteWorktree(Box::new(ConfirmDeleteWorktreePrompt {
                previous: ManageWorktreesPrompt {
                    return_to: None,
                    project: project.clone(),
                    entries: Vec::new(),
                    others: Vec::new(),
                    leftovers: Vec::new(),
                    loading: false,
                    selected: None,
                    error: None,
                },
                project: project.clone(),
                path: std::path::PathBuf::from("/srv/wt/free-dw"),
                label: "br-dw".to_string(),
                branch: Some("br-dw".to_string()),
                maker,
                dirty,
                delete_branch: true,
                focus: DeleteWorktreeFocus::Cancel,
            })),
        )
    };
    let fg = |buf: &Buffer, words: &str| {
        let at = occurrences(buf, words);
        assert!(
            !at.is_empty(),
            "{words:?} is not on screen:\n{}",
            screen(buf)
        );
        buf[at[0]].fg
    };
    let buf = prompt(ManagerMaker::Dux, DirtyState::Dirty { files: None });
    assert_eq!(fg(&buf, "will be removed from disk"), danger);
    assert_eq!(fg(&buf, "This worktree has uncommitted"), danger);
    let buf = prompt(
        ManagerMaker::Dux,
        DirtyState::Unchecked("git timed out".into()),
    );
    assert_eq!(fg(&buf, "dux could not check this worktree"), warning);
    let buf = prompt(
        ManagerMaker::Unknown(dux_core::worker::MakerDoubt::InDuxFolder),
        DirtyState::Dirty { files: Some(2) },
    );
    assert_eq!(fg(&buf, "dux cannot tell whether"), danger);
    // A worktree whose folder is not there is only unregistered, whoever made it: the
    // confirmation says its branch stays, and nothing is removed from disk.
    for maker in [
        ManagerMaker::Dux,
        ManagerMaker::Unknown(dux_core::worker::MakerDoubt::InDuxFolder),
    ] {
        let buf = prompt(maker, DirtyState::NoFolder);
        assert_eq!(fg(&buf, "it may be on a disk"), warning);
        assert_eq!(occurrences(&buf, "stays.").len(), 1, "{}", screen(&buf));
        assert_eq!(occurrences(&buf, "will be removed from disk"), Vec::new());
        assert_eq!(
            occurrences(&buf, "Also delete"),
            Vec::new(),
            "{}",
            screen(&buf)
        );
    }
}

#[test]
fn the_agent_provider_picker_chips_the_agent_and_its_path() {
    let mut app = test_app(default_bindings());
    let mut prompt = super::test_support::agent_provider_prompt();
    prompt.session_label = "agent-cap".to_string();
    prompt.worktree_path = "/srv/wt-cap".to_string();
    let buf = open(&mut app, PromptState::ChangeAgentProvider(prompt));
    assert_chipped(&app, &buf, "agent-cap");
    assert_chipped(&app, &buf, "/srv/wt-cap");
}

#[test]
fn the_default_provider_picker_chips_the_current_default() {
    let mut app = test_app(default_bindings());
    let mut prompt = super::test_support::default_provider_prompt();
    prompt.current = ProviderKind::new("prov-gd");
    let buf = open(&mut app, PromptState::ChangeDefaultProvider(prompt));
    assert_chipped(&app, &buf, "prov-gd");
}

#[test]
fn the_project_provider_picker_chips_the_project_and_both_providers() {
    let mut app = test_app(default_bindings());
    let mut prompt = super::test_support::project_default_provider_prompt(
        "p1".to_string(),
        "proj-pp".to_string(),
    );
    prompt.current = ProviderKind::new("prov-cur");
    prompt.global_default = ProviderKind::new("prov-glob");
    let buf = open(&mut app, PromptState::ChangeProjectDefaultProvider(prompt));
    assert_chipped(&app, &buf, "proj-pp");
    assert_chipped(&app, &buf, "prov-cur");
    assert_chipped(&app, &buf, "prov-glob");
}

#[test]
fn the_theme_picker_chips_the_current_theme() {
    let mut app = test_app(default_bindings());
    let options = crate::theme::discover_available(&app.engine.paths);
    let buf = open(
        &mut app,
        PromptState::ChangeTheme(ChangeThemePrompt {
            options,
            selected: 0,
            current: "theme-cur".to_string(),
        }),
    );
    assert_chipped(&app, &buf, "theme-cur");
}

#[test]
fn the_editor_picker_chips_the_agent_and_its_path() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::PickEditor {
            session_label: "agent-pe".to_string(),
            worktree_path: "/srv/wt-pe".to_string(),
            editors: Vec::new(),
            selected: 0,
        },
    );
    assert_chipped(&app, &buf, "agent-pe");
    assert_chipped(&app, &buf, "/srv/wt-pe");
}

fn named_project(app: &App, name: &str, path: &str) -> Project {
    let mut project = app.engine.projects[0].clone();
    project.name = name.to_string();
    project.path = path.to_string();
    project
}

#[test]
fn the_worktree_manager_chips_the_project_and_its_repository() {
    let mut app = test_app(default_bindings());
    let project = named_project(&app, "proj-mw", "/srv/repo-mw");
    let buf = open(
        &mut app,
        PromptState::ManageWorktrees(ManageWorktreesPrompt {
            return_to: None,
            project,
            entries: Vec::new(),
            others: Vec::new(),
            leftovers: Vec::new(),
            loading: false,
            selected: None,
            error: None,
        }),
    );
    assert_chipped(&app, &buf, "proj-mw");
    assert_chipped(&app, &buf, "/srv/repo-mw");
}

#[test]
fn the_worktree_picker_chips_the_project_and_its_repository() {
    let mut app = test_app(default_bindings());
    let project = named_project(&app, "proj-pw", "/srv/repo-pw");
    let buf = open(
        &mut app,
        PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries: Vec::new(),
            loading: false,
            selected: None,
            error: None,
        }),
    );
    assert_chipped(&app, &buf, "proj-pw");
    assert_chipped(&app, &buf, "/srv/repo-pw");
}

/// A worktree no agent holds that no agent can start in is listed apart from
/// the worktrees agents hold, with the engine's words for why, its names
/// chipped.
#[test]
fn the_worktree_picker_says_why_a_worktree_no_agent_holds_cannot_be_picked() {
    let mut app = test_app(default_bindings());
    let project = named_project(&app, "proj-pw", "/srv/repo-pw");
    let entry = |path: &str, checkout, folder_gone| crate::app::ProjectWorktreeEntry {
        path: std::path::PathBuf::from(path),
        branch_name: "feature".to_string(),
        branch: Some("feature".to_string()),
        made_by: dux_core::worker::WorktreeMaker::Person,
        checkout,
        holder: None,
        folder: dux_core::worker::WorktreeFolder::OutsideDuxFolder,
        made_for_other: None,
        folder_gone,
        locked: false,
    };
    let entries = vec![
        entry("/srv/gone-pw", None, true),
        entry(
            "/srv/other-pw",
            Some(dux_core::worker::WorktreeCheckout::OtherProject {
                name: "proj-other".to_string(),
            }),
            false,
        ),
    ];
    let rows = crate::app::project_worktree_visual_rows(&entries, Listing::Loaded, None);
    assert!(
        !rows.iter().any(|row| matches!(
            row,
            crate::app::ProjectWorktreeVisualRow::Header("Already Has Agent")
        )),
        "{rows:?}"
    );

    let buf = open(
        &mut app,
        PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries,
            loading: false,
            selected: None,
            error: None,
        }),
    );

    let flat = screen(&buf)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(flat.contains("Its folder is gone."), "{flat}");
    assert!(
        flat.contains("This is the checkout of project proj-other ."),
        "{flat}"
    );
    let dim = Style::default().fg(app.theme.hint_dim_desc_fg);
    assert_chipped_as(&buf, "proj-other", app.theme.name_style_in(dim));
}

/// The row of a worktree an agent holds names that agent as the person knows
/// it, never by its id.
#[test]
fn the_worktree_picker_names_the_agent_that_holds_a_worktree() {
    let mut app = test_app(default_bindings());
    let project = named_project(&app, "proj-pw", "/srv/repo-pw");
    let entries = vec![crate::app::ProjectWorktreeEntry {
        path: std::path::PathBuf::from("/srv/held-pw"),
        branch_name: "feature".to_string(),
        branch: Some("feature".to_string()),
        made_by: dux_core::worker::WorktreeMaker::Dux,
        checkout: None,
        holder: Some(dux_core::worker::WorktreeHolder {
            session_id: "7ad645bb-e470".to_string(),
            name: "retry-review".to_string(),
        }),
        folder: dux_core::worker::WorktreeFolder::ProjectFolder,
        made_for_other: None,
        folder_gone: false,
        locked: false,
    }];

    let buf = open(
        &mut app,
        PromptState::PickProjectWorktree(PickProjectWorktreePrompt {
            project,
            entries,
            loading: false,
            selected: None,
            error: None,
        }),
    );

    let shown = screen(&buf);
    assert!(shown.contains("retry-review"), "{shown}");
    assert!(!shown.contains("7ad645bb"), "{shown}");
}

#[test]
fn the_pull_request_dialog_chips_the_project() {
    let mut app = test_app(default_bindings());
    let project = named_project(&app, "proj-pr", "/srv/repo-pr");
    let buf = open(
        &mut app,
        PromptState::PullRequestInput {
            project: Some(project),
            input: TextInput::new(),
            focus: PullRequestInputFocus::Input,
        },
    );
    assert_chipped(&app, &buf, "proj-pr");
}

/// Assert `name` is a chip on the row of the screen that carries `marker`.
/// The agent's name also labels the header and its sidebar row behind the
/// overlay, so only the occurrence in the dialog is asked about.
fn assert_chipped_on_row_with(app: &App, buf: &Buffer, name: &str, marker: &str) {
    assert_chipped_on_row_with_as(buf, name, marker, app.theme.name_style());
}

/// [`assert_chipped_on_row_with`] for a name in quiet or dimmed words.
fn assert_chipped_on_row_with_as(buf: &Buffer, name: &str, marker: &str, chip: Style) {
    let shown = screen(buf);
    let row = occurrences(buf, marker).first().map_or_else(
        || panic!("{marker:?} is not on screen:\n{shown}"),
        |(_, y)| *y,
    );
    let hits: Vec<_> = occurrences(buf, name)
        .into_iter()
        .filter(|(_, y)| *y == row)
        .collect();
    assert!(
        !hits.is_empty(),
        "{name:?} is not beside {marker:?}:\n{shown}"
    );
    for (x, y) in hits {
        assert_eq!(
            (Some(buf[(x, y)].fg), Some(buf[(x, y)].bg)),
            (chip.fg, chip.bg),
            "{shown}"
        );
    }
}

#[test]
fn the_attach_pull_request_dialog_chips_the_agent_it_joins() {
    let mut app = test_app(default_bindings());
    let agent = app.engine.sessions[0].display_label();
    let buf = open(
        &mut app,
        PromptState::AttachPullRequestInput {
            session_id: "session-1".to_string(),
            back: crate::app::test_support::pull_requests_prompt("session-1"),
            input: TextInput::new(),
        },
    );
    assert_chipped_on_row_with_as(&buf, &agent, "pull request on", hint_chip(&app));
}

#[test]
fn the_pull_requests_modal_chips_the_agent() {
    let mut app = test_app(default_bindings());
    let agent = app.engine.sessions[0].display_label();
    let buf = open(
        &mut app,
        PromptState::PullRequests(crate::app::test_support::pull_requests_prompt("session-1")),
    );
    assert_chipped_on_row_with(&app, &buf, &agent, "Agent:");
}

#[test]
fn the_standalone_name_dialog_chips_the_default_name_and_the_folder() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::NameStandaloneAgent {
            folder: crate::app::StandaloneFolder::Picked("/srv/notes-ns".to_string()),
            input: TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            focus: crate::app::NameStandaloneAgentFocus::Input,
        },
    );
    assert_chipped_on_row(&app, &buf, "defaults to", "notes-ns");
    assert_chipped_as(&buf, "/srv/notes-ns", hint_chip(&app));
}

#[test]
fn the_configure_dialog_chips_the_project() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::ConfigureStartupCommand {
            return_to: None,
            project_id: "p1".to_string(),
            project_name: "proj-cfg".to_string(),
            input: TextInput::with_text("npm install".to_string()).with_multiline(6),
            focus: ConfigureFieldFocus::default(),
        },
    );
    assert_chipped(&app, &buf, "proj-cfg");
}

#[test]
fn the_browse_dialog_chips_the_folder_in_its_title() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::BrowseProjects {
            purpose: BrowsePurpose::AddProject,
            current_dir: std::path::PathBuf::from("/srv/browse-dir"),
            entries: Vec::new(),
            loading: false,
            selected: 0,
            filter: TextInput::new(),
            searching: false,
            editing_path: false,
            path_input: TextInput::new(),
            tab_completions: Vec::new(),
            tab_index: 0,
            project_chooser: crate::app::StandaloneProjectChooser::default(),
        },
    );
    assert_chipped_on_row(&app, &buf, "Add Project", "/srv/browse-dir");
}

#[test]
fn the_new_agent_dialog_chips_the_worktree_it_starts_in() {
    let mut app = test_app(default_bindings());
    let project = app.engine.projects[0].clone();
    let buf = open(
        &mut app,
        PromptState::NameNewAgent {
            request: CreateAgentRequest::ExistingManagedWorktree {
                project,
                worktree_path: std::path::PathBuf::from("/srv/wt-na"),
                branch_name: "existing-na".to_string(),
                custom_name: None,
            },
            input: TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            copy_changes: false,
            uncommitted_files: None,
            copy_start_warning: None,
            review_copy: None,
            focus: NameNewAgentFocus::Input,
        },
    );
    assert_chipped_as(&buf, "/srv/wt-na", hint_chip(&app));
}

/// The clone form shows its names only inside its own fields, which are
/// typed text rather than prose, so its body carries no name to chip.
#[test]
fn the_clone_dialog_shows_names_only_in_its_fields() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::CloneProject {
            address: TextInput::with_text("https://example.com/acme/widget-cl".to_string()),
            destination: TextInput::with_text("/srv/code/widget-cl".to_string()),
            destination_edited: false,
            start_folder: std::path::PathBuf::from("/srv/code"),
            agent_name: TextInput::new(),
            randomize_name: false,
            randomized_name: None,
            focus: CloneProjectFocus::Address,
            pull_request: None,
        },
    );
    let OverlayMouseLayout::CloneProject {
        address,
        destination,
        ..
    } = app.overlay_layout.active
    else {
        panic!("expected the clone form's layout");
    };
    let rows: Vec<u16> = occurrences(&buf, "widget-cl")
        .into_iter()
        .map(|(_, y)| y)
        .collect();
    assert_eq!(
        rows,
        vec![address.expect("the address field").y, destination.y],
        "the name appears outside the fields:\n{}",
        screen(&buf)
    );

    // The pull request's form is prose: the repository, the pull request, its
    // title and branch, the read-only address and the folder it adds are all
    // chips, and the review copy warning chips the branch it names.
    let warning = dux_core::prose::Prose::new()
        .text("Branch ")
        .quoted("fix-docs-pr")
        .text(" will be checked out in the project folder.")
        .into_segments();
    let offer = dux_core::pr_reference::PullRequestCloneFacts {
        address: "https://ghe.example/acme/widget-pr.git".to_string(),
        host: "github.com".to_string(),
        owner_repo: "acme/widget-pr".to_string(),
        number: 3,
        title: "Fix the \u{202e}docs-pr".to_string(),
        state: "OPEN".to_string(),
        head_branch: "fix-docs-pr".to_string(),
        head_oid: None,
        review_copy: dux_core::status_text::ReviewCopyOutlook::Needed {
            reason: "busy".to_string(),
            branch: "fix-docs-pr".to_string(),
            copy_branch: "fix-docs-pr-review".to_string(),
            warning,
        },
    };
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::CloneProject {
            address: TextInput::with_text(offer.address.clone()),
            destination: TextInput::with_text("/srv/code/dest-pr".to_string()),
            destination_edited: false,
            start_folder: std::path::PathBuf::from("/srv/code"),
            agent_name: TextInput::with_text("fix-docs-pr".to_string()),
            randomize_name: false,
            randomized_name: None,
            focus: CloneProjectFocus::Destination,
            pull_request: Some(Box::new(crate::app::PullRequestClone {
                review_copy: offer.review_copy.clone(),
                offer,
                reference: "https://github.com/acme/widget-pr/pull/3".to_string(),
                incomplete_summary: None,
                has_projects: true,
                folder: crate::app::PrFolder::Checkout {
                    path: "/srv/code/checkout-pr".to_string(),
                },
                review_copy_agreed: false,
                checked_review: None,
                edits: 0,
                check_purpose: crate::app::pr_clone::PrFolderCheck::Open,
                checking: false,
                error: None,
            })),
        },
    );
    assert_chipped(&app, &buf, "github.com/acme/widget-pr");
    assert_chipped(&app, &buf, "/srv/code/checkout-pr");
    assert_chipped_as(&buf, "Fix the docs-pr", hint_chip(&app));
    assert_chipped(&app, &buf, "https://ghe.example/acme/widget-pr.git");
    assert_chipped_on_row_as(&buf, "from branch", "fix-docs-pr", hint_chip(&app));
    assert_chipped_on_row(&app, &buf, "will be checked out", "fix-docs-pr");
}

#[test]
fn the_macro_dialogs_chip_the_macro() {
    let mut app = test_app(default_bindings());
    let buf = open(
        &mut app,
        PromptState::EditMacros {
            entries: Vec::new(),
            selected: 0,
            editing: None,
            pending_delete: Some(PendingMacroDelete {
                name: "macro-dm".to_string(),
                focus: ConfirmFocus::Cancel,
            }),
        },
    );
    assert_chipped(&app, &buf, "macro-dm");

    let buf = open(
        &mut app,
        PromptState::EditMacros {
            entries: Vec::new(),
            selected: 0,
            editing: Some(MacroEditState {
                id: Some("macro-ed".to_string()),
                name_input: TextInput::with_text("renamed".to_string()),
                text_input: TextInput::with_text("hello".to_string()).with_multiline(8),
                surface: crate::config::MacroSurface::Both,
                focus: MacroEditFocus::Name,
            }),
            pending_delete: None,
        },
    );
    assert_chipped(&app, &buf, "macro-ed");
}

/// The production half of a source file: everything before its test module.
fn production_source(source: &str) -> &str {
    source
        .find("#[cfg(test)]\nmod tests")
        .map_or(source, |end| &source[..end])
}

/// `source` with every comment and every string or char literal's contents
/// blanked to spaces (newlines kept), so a brace or a word inside one can
/// neither look like code nor unbalance the nesting count. Same length in
/// chars as the input, so a position in one is the same position in the other.
fn code_only(source: &str) -> Vec<char> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = chars.clone();
    let blank = |out: &mut Vec<char>, i: usize| {
        if out[i] != '\n' {
            out[i] = ' ';
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let next = chars.get(i + 1).copied();
        match chars[i] {
            '/' if next == Some('/') => {
                while i < chars.len() && chars[i] != '\n' {
                    blank(&mut out, i);
                    i += 1;
                }
            }
            '/' if next == Some('*') => {
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    blank(&mut out, i);
                    i += 1;
                }
                for _ in 0..2 {
                    if i < chars.len() {
                        blank(&mut out, i);
                        i += 1;
                    }
                }
            }
            'r' if matches!(next, Some('"' | '#'))
                && (i == 0 || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')) =>
            {
                let mut j = i + 1;
                let mut hashes = 0;
                while chars.get(j) == Some(&'#') {
                    hashes += 1;
                    j += 1;
                }
                if chars.get(j) != Some(&'"') {
                    i += 1;
                    continue;
                }
                j += 1;
                while j < chars.len() {
                    if chars[j] == '"' && (1..=hashes).all(|k| chars.get(j + k) == Some(&'#')) {
                        break;
                    }
                    blank(&mut out, j);
                    j += 1;
                }
                i = j + 1 + hashes;
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        blank(&mut out, i);
                        i += 1;
                    }
                    if i < chars.len() {
                        blank(&mut out, i);
                        i += 1;
                    }
                }
                i += 1;
            }
            // A char literal ('x', '\n', '{'); a lifetime ('a) has no closing
            // quote two or more places on and is left alone.
            '\'' if next == Some('\\') || chars.get(i + 2) == Some(&'\'') => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    if chars[i] == '\\' {
                        blank(&mut out, i);
                        i += 1;
                    }
                    if i < chars.len() {
                        blank(&mut out, i);
                        i += 1;
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// The 1-based line of every ratatui `Wrap` struct literal in `source` whose
/// statement carries no `chip-free:` reason: not in the statement's own text
/// (comments included), and not on the comment lines directly above it. The
/// literal is found as a token, wherever the formatter put its line breaks and
/// however its path is qualified, so a call split across lines, a
/// `ratatui::widgets::` prefix or a literal bound to a variable first are all
/// seen.
fn unreasoned_ratatui_wraps(source: &str) -> Vec<usize> {
    let original: Vec<char> = source.chars().collect();
    let code = code_only(source);
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let line_of = |pos: usize| original[..pos].iter().filter(|c| **c == '\n').count() + 1;
    let word: Vec<char> = concat!("Wr", "ap").chars().collect();
    let mut found = Vec::new();
    let mut p = 0;
    while p + word.len() <= code.len() {
        let is_token = code[p..p + word.len()] == word[..]
            && (p == 0 || !ident(code[p - 1]))
            && code.get(p + word.len()).is_none_or(|c| !ident(*c));
        let literal = is_token && {
            let mut q = p + word.len();
            while code.get(q).is_some_and(|c| c.is_whitespace()) {
                q += 1;
            }
            code.get(q) == Some(&'{')
        };
        if !literal {
            p += 1;
            continue;
        }
        // The enclosing statement: back to the `;`, `{` or `}` that ends the
        // one before it, forward to the `;` or `}` that ends this one.
        // Walking backwards, an unmatched `(` or `[` is a call or index the
        // literal sits inside, so the statement goes on; an unmatched `{` is the
        // block it sits in, and a `}` or `;` at this level ends the one before.
        let mut depth = 0u32;
        let mut start = 0;
        for i in (0..p).rev() {
            match code[i] {
                ';' | '}' | '{' if depth == 0 => {
                    start = i + 1;
                    break;
                }
                ')' | ']' | '}' => depth += 1,
                '(' | '[' | '{' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        let mut depth = 0i32;
        let mut end = code.len();
        for (i, c) in code.iter().enumerate().skip(p) {
            match c {
                '(' | '[' | '{' => depth += 1,
                '}' | ';' if depth <= 0 => {
                    end = i;
                    break;
                }
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            }
        }
        let statement: String = original[start..end].iter().collect();
        let first_line = line_of(start + statement.len() - statement.trim_start().len());
        let lines: Vec<&str> = source.lines().collect();
        let above = lines[..first_line - 1]
            .iter()
            .rev()
            .take_while(|line| line.trim_start().starts_with("//"))
            .any(|line| line.contains("chip-free:"));
        if !statement.contains("chip-free:") && !above {
            found.push(line_of(p));
        }
        p += word.len();
    }
    found
}

/// The guard's scanner on the shapes a formatter or a hand can give the call:
/// split across lines, a qualified path, the literal bound first, and the
/// reason written anywhere in the statement or on the line above it.
#[test]
fn the_wrap_scan_sees_every_shape_of_a_ratatui_wrap() {
    let w = concat!("Wr", "ap");
    let cases: Vec<(String, Vec<usize>)> = vec![
        (format!("p.wrap({w} {{ trim: false }});\n"), vec![1]),
        (
            format!(
                "frame.render_widget(\n    Paragraph::new(lines)\n        .wrap(\n            \
                 {w} {{ trim: false }},\n        ),\n    area,\n);\n"
            ),
            vec![4],
        ),
        (
            format!("p.wrap(ratatui::widgets::{w} {{ trim: true }});\n"),
            vec![1],
        ),
        (
            format!("let wrap = {w}{{ trim: false }};\np.wrap(wrap);\n"),
            vec![1],
        ),
        (
            format!("// chip-free: constant words.\np.wrap({w} {{ trim: false }});\n"),
            vec![],
        ),
        (
            format!(
                "Paragraph::new(x)\n    // chip-free: a legend.\n    .wrap(\n        {w} {{ trim: \
                 false }},\n    )\n    .render(a, b);\n"
            ),
            vec![],
        ),
        (
            format!(
                "// chip-free: only the first.\na.wrap({w} {{ trim: false }});\nb.wrap({w} {{ \
                 trim: false }});\n"
            ),
            vec![3],
        ),
        (
            format!(
                "/// Renders like `{w} {{ trim: false }}`.\nlet s = \"{w} {{\";\nNo{w} {{ x: 1 }};\n"
            ),
            vec![],
        ),
    ];
    for (source, expected) in cases {
        assert_eq!(unreasoned_ratatui_wraps(&source), expected, "{source}");
    }
}

/// ratatui's `Wrap` breaks at a chip's pads and between the words of a
/// multi-word name, so a body that can carry a chip must be pre-wrapped by the
/// shared wrapper instead. A paragraph that genuinely never carries one says
/// so on the line before, with its reason.
#[test]
fn no_paragraph_that_can_carry_a_chip_is_wrapped_by_ratatui() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut offenders = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).expect("read src") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("read source");
            for line in unreasoned_ratatui_wraps(production_source(&source)) {
                offenders.push(format!("{}:{line}", path.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these paragraphs wrap with ratatui's Wrap; pre-wrap them with \
         wrap_styled_lines (render_wrapped_body) or mark them `// chip-free: <reason>`:\n{}",
        offenders.join("\n")
    );
}

/// Assert every cell of every occurrence of `words` is the dialog body text:
/// the theme's `text_fg` on the modal surface, never the host terminal's
/// default foreground.
fn assert_body_text(app: &App, buf: &Buffer, words: &str) {
    let hits = occurrences(buf, words);
    let shown = screen(buf);
    assert!(!hits.is_empty(), "{words:?} is not on screen:\n{shown}");
    let len = usize_to_u16_wrapping(words.chars().count());
    for (x, y) in hits {
        for cx in x..x + len {
            let cell = &buf[(cx, y)];
            assert_eq!(
                (cell.fg, cell.bg),
                (app.theme.text_fg, app.theme.overlay_bg),
                "{words:?} at ({x},{y}) is not body text at column {cx}:\n{shown}"
            );
        }
    }
}

/// A light theme is where the terminal's default foreground (white in a dark
/// terminal) disappears into the modal surface, so the body text is asked
/// about there: the prose around a chip, in two dialogs.
#[test]
fn dialog_body_text_is_the_themes_text_color_on_a_light_theme() {
    let mut app = test_app(default_bindings());
    app.theme = crate::theme::load("github_light", &app.engine.paths).expect("github_light");
    let project_id = project_with_agents(&mut app, 2);
    let buf = open(
        &mut app,
        PromptState::ConfirmDeleteProject {
            attached: Vec::new(),
            project_id: project_id.clone(),
            project_name: "proj-light".to_string(),
            agent_count: 2,
            focus: ConfirmFocus::Cancel,
            return_to: None,
            worktree_files: Vec::new(),
        },
    );
    assert_body_text(&app, &buf, "The source checkout is kept.");
    assert_chipped(&app, &buf, "proj-light");

    let buf = open(
        &mut app,
        PromptState::ConfirmRemoveProject {
            attached: Vec::new(),
            project_id,
            project_name: "proj-light".to_string(),
            agent_count: 2,
            orphaned: false,
            focus: ConfirmFocus::Cancel,
            return_to: None,
        },
    );
    assert_body_text(&app, &buf, "This removes");
}
