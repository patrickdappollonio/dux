//! Once a look found a folder other than the one dux made at a managed agent's worktree, and
//! marked its record replaced, nothing dux does for that agent writes in the folder there:
//! each write refuses with a sentence saying dux cannot confirm the folder is the one it made,
//! and the Changes pane still reads what is there.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::test_support::{agent_worktree, repo, sample_project, test_engine};
use crate::engine::{Command, Engine};
use crate::worker::{PullTarget, WorkerEvent};

/// What `git` prints in `dir`.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::test_support::git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

/// What every refusal says.
const CANNOT_CONFIRM: &str = "cannot confirm the folder at";

/// An engine with project `p1` and agent `s-agent`, whose worktree the person removed and
/// replaced with one of their own on branch `mine`, with a file untracked, one staged and one
/// changed; the agent's worktree record is marked replaced, as a look marks it.
fn replaced() -> (Engine, crate::test_scratch::ScratchDir, PathBuf, PathBuf) {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let real = tmp.path().canonicalize().unwrap();
    let worktree = agent_worktree(&mut engine, &real, &repo, "agent");
    for session in &engine.sessions {
        engine.session_store.create_session(session).unwrap();
    }
    let record = engine
        .session_store
        .agent_worktree_now("s-agent")
        .unwrap()
        .expect("the agent's worktree record");
    git(
        &repo,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            worktree.to_str().unwrap(),
        ],
    );
    std::fs::write(worktree.join("untracked.txt"), "the person's\n").unwrap();
    std::fs::write(worktree.join("staged.txt"), "staged\n").unwrap();
    git(&worktree, &["add", "staged.txt"]);
    std::fs::write(worktree.join("f.txt"), "changed by the person\n").unwrap();
    engine
        .session_store
        .note_worktree_replaced(record.id, record.identity)
        .unwrap();
    (engine, tmp, repo, worktree)
}

/// Everything in the person's worktree a write would change.
fn untouched(repo: &Path, worktree: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(worktree.join(name)).unwrap_or_default();
    vec![
        git(worktree, &["rev-parse", "HEAD"]),
        git(
            worktree,
            &["status", "--porcelain=v1", "--untracked-files=all"],
        ),
        git(repo, &["for-each-ref"]),
        read("untracked.txt"),
        read("staged.txt"),
        read("f.txt"),
    ]
}

/// Applies `command` and waits for what its work said when it ended.
fn said_by(engine: &mut Engine, command: Command) -> String {
    let _ = engine.apply(command);
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let said = match &event {
            WorkerEvent::StatusOpCompleted { resolved } => Some(format!("{resolved:?}")),
            WorkerEvent::PullCompleted { status, .. } => Some(format!("{status:?}")),
            _ => None,
        };
        let _ = engine.process_worker_event(event);
        if let Some(said) = said {
            return said;
        }
    }
    panic!("the command's work never ended");
}

/// `act` refuses, saying dux cannot confirm the folder is the one it made, and leaves the
/// person's worktree as it was.
fn refused(act: impl FnOnce(&mut Engine, &Path) -> String) {
    let (mut engine, _tmp, repo, worktree) = replaced();
    let before = untouched(&repo, &worktree);

    let said = act(&mut engine, &worktree);

    assert!(said.contains(CANNOT_CONFIRM), "{said}");
    assert_eq!(untouched(&repo, &worktree), before, "{said}");
}

#[test]
fn a_stage_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::StageFile {
                worktree_path: worktree.to_path_buf(),
                path: "untracked.txt".to_string(),
            },
        )
    });
}

#[test]
fn an_unstage_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::UnstageFile {
                worktree_path: worktree.to_path_buf(),
                path: "staged.txt".to_string(),
            },
        )
    });
}

#[test]
fn a_commit_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::CommitChanges {
                worktree_path: worktree.to_path_buf(),
                message: "into the person's worktree".to_string(),
                success_message: "Committed.".to_string(),
            },
        )
    });
}

#[test]
fn a_discard_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::DiscardFileLive {
                worktree_path: worktree.to_path_buf(),
                path: "f.txt".to_string(),
            },
        )
    });
}

#[test]
fn a_push_from_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::Push {
                worktree_path: worktree.to_path_buf(),
            },
        )
    });
}

#[test]
fn a_pull_into_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        said_by(
            engine,
            Command::Pull {
                repo_path: worktree.to_path_buf(),
                target: PullTarget::Session,
                busy_message: "Pulling".to_string().into(),
                already_running_message: "Already pulling".to_string().into(),
            },
        )
    });
}

#[test]
fn a_startup_command_rerun_in_a_replaced_worktree_is_refused() {
    refused(|engine, worktree| {
        engine.projects[0].startup_command = Some("touch rerun.txt".to_string());
        let answer = engine.apply_wire(crate::wire::WireCommand::RerunStartupCommand {
            session_id: "s-agent".to_string(),
        });
        let said = match answer {
            Err(err) => format!("{err:#}"),
            Ok(outcome) => format!("{outcome:?}"),
        };
        assert!(!worktree.join("rerun.txt").exists(), "{said}");
        said
    });
}

#[test]
fn a_terminal_for_an_agent_whose_worktree_was_replaced_is_refused() {
    refused(|engine, _| {
        engine.config.terminal.command = "cat".to_string();
        engine.config.terminal.args = vec![];
        let opened = engine.create_companion_terminal("s-agent", 24, 80);
        assert!(engine.companion_terminals.is_empty(), "{opened:?}");
        format!("{:#}", opened.expect_err("the terminal is refused"))
    });
}

/// The gate both surfaces ask before a stage, an unstage, a discard or a commit refuses them
/// with the sentence, while the Changes pane still reads what is there.
#[test]
fn the_changes_pane_of_a_replaced_worktree_reads_and_refuses_every_write() {
    let (engine, _tmp, _repo, worktree) = replaced();

    let access = engine.session_git_access("s-agent").expect("a known agent");

    assert!(access.changes_panel_works(), "{access:?}");
    assert_eq!(access.directory(), worktree);
    assert!(!access.mutations_allowed(), "{access:?}");
    let refusal = access.quiet_reason_prose().expect("a refusal").plain();
    assert!(refusal.contains(CANNOT_CONFIRM), "{refusal}");
}
