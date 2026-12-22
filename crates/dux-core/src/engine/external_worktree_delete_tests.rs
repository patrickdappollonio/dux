//! Deleting an agent that runs in a git worktree the person made.

use std::path::{Path, PathBuf};

use crate::branch_history::{BoxWire, BranchAnswersWire, PinnedBranch};
use crate::engine::test_support::{sample_project, sample_standalone_session, test_engine};
use crate::model::{AgentWorkspace, ExternalWorkspace};
use crate::wire::WireCommand;

/// A repository with a worktree added by hand, outside dux's folder, on a
/// branch of its own, with work in it that is not committed.
struct PersonsWorktree {
    _root: tempfile::TempDir,
    repo: PathBuf,
    worktree: PathBuf,
    branch_tip: String,
    earlier_tip: String,
}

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
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

impl PersonsWorktree {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        git(&repo, &["add", "README.md"]);
        git(&repo, &["commit", "-m", "init"]);
        let worktree = root.path().join("elsewhere").join("repo-mine");
        git(
            &repo,
            &["worktree", "add", "-b", "mine", &worktree.to_string_lossy()],
        );
        std::fs::write(worktree.join("notes.txt"), "my own work\n").unwrap();
        // A branch the worktree was on before, for the second box to name.
        git(&repo, &["branch", "earlier", "main"]);
        let branch_tip = git(&repo, &["rev-parse", "--verify", "refs/heads/mine"]);
        let earlier_tip = git(&repo, &["rev-parse", "--verify", "refs/heads/earlier"]);
        let worktree = std::fs::canonicalize(&worktree).unwrap();
        Self {
            _root: root,
            repo,
            worktree,
            branch_tip,
            earlier_tip,
        }
    }

    /// The folder, its files, its registration with git and its branch are
    /// all as they were made.
    fn assert_untouched(&self, case: &str) {
        assert_eq!(
            std::fs::read_to_string(self.worktree.join("notes.txt")).ok(),
            Some("my own work\n".to_string()),
            "{case}: the uncommitted file in the worktree"
        );
        assert!(
            self.worktree.join("README.md").is_file(),
            "{case}: the committed file in the worktree"
        );
        let listed = git(&self.repo, &["worktree", "list", "--porcelain"]);
        assert!(
            listed
                .lines()
                .any(|line| line == format!("worktree {}", self.worktree.display())),
            "{case}: git no longer lists the worktree:\n{listed}"
        );
        assert_eq!(
            git(&self.repo, &["rev-parse", "--verify", "refs/heads/mine"]),
            self.branch_tip,
            "{case}: the branch"
        );
        assert_eq!(
            git(&self.repo, &["rev-parse", "--verify", "refs/heads/earlier"]),
            self.earlier_tip,
            "{case}: the branch the worktree was on before"
        );
        assert_eq!(
            git(
                &self.worktree,
                &["symbolic-ref", "--quiet", "--short", "HEAD"]
            ),
            "mine",
            "{case}: the branch checked out in the worktree"
        );
    }
}

/// Every way a delete request can speak about the agent's branches.
fn branch_answers(
    persons: &PersonsWorktree,
) -> Vec<(&'static str, Option<bool>, Option<BranchAnswersWire>)> {
    let ticked = |name: &str, oid: &str| BoxWire {
        delete: true,
        branches: vec![PinnedBranch {
            name: name.to_string(),
            oid: oid.to_string(),
        }],
        unchecked: None,
        offered: vec![name.to_string()],
    };
    let pinned = ticked("mine", &persons.branch_tip);
    vec![
        ("branch unasked", None, None),
        ("branch kept", Some(false), None),
        ("branch deleted (legacy)", Some(true), None),
        (
            "branch box ticked",
            None,
            Some(BranchAnswersWire {
                current: Some(pinned.clone()),
                others: None,
            }),
        ),
        (
            "both boxes ticked",
            None,
            Some(BranchAnswersWire {
                current: Some(pinned),
                others: Some(ticked("earlier", &persons.earlier_tip)),
            }),
        ),
    ]
}

/// Process what the engine has to process until nothing more arrives for a
/// while, reaping stopped programs and starting the removals they waited for,
/// so a removal that would finish later is seen before anything is asserted.
fn settle(engine: &mut crate::engine::Engine) {
    let quiet = std::time::Duration::from_millis(300);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut last_event = std::time::Instant::now();
    while last_event.elapsed() < quiet && std::time::Instant::now() < deadline {
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        if let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(50))
        {
            let _ = engine.process_worker_event(event);
            last_event = std::time::Instant::now();
        }
    }
}

/// An engine with project `p1` at the person's repository and agent `x1` in
/// their worktree, recorded in the store too.
fn engine_with_external_agent(
    persons: &PersonsWorktree,
) -> (crate::engine::Engine, crate::test_scratch::ScratchDir) {
    let (mut engine, tmp) = test_engine();
    engine
        .projects
        .push(sample_project("p1", &persons.repo.to_string_lossy()));
    let mut session = sample_standalone_session("x1", "/unused");
    session.workspace = external_workspace(persons);
    engine.session_store.upsert_session(&session).unwrap();
    engine.sessions.push(session);
    (engine, tmp)
}

fn external_workspace(persons: &PersonsWorktree) -> AgentWorkspace {
    AgentWorkspace::External(ExternalWorkspace {
        project_id: "p1".to_string(),
        project_path: Some(persons.repo.to_string_lossy().into_owned()),
        source_branch: "main".to_string(),
        branch_name: "mine".to_string(),
        initial_branch: "mine".to_string(),
        worktree_path: persons.worktree.to_string_lossy().into_owned(),
    })
}

/// Whether the request asks for a branch to be deleted.
fn asks_for_a_branch(delete_branch: Option<bool>, branches: Option<&BranchAnswersWire>) -> bool {
    delete_branch == Some(true)
        || branches.is_some_and(|answers| {
            [&answers.current, &answers.others]
                .into_iter()
                .flatten()
                .any(|answer| answer.delete)
        })
}

/// Whatever a delete of the agent asks for (its worktree, its branch, its
/// folder, in every combination), the person's worktree, its files, its
/// registration with git and its branch stay. A request to remove the
/// worktree, the folder or a branch is refused and keeps the agent; any other
/// delete removes dux's record only.
#[test]
fn deleting_an_agent_in_the_persons_worktree_removes_nothing_of_theirs() {
    let persons = PersonsWorktree::new();
    for delete_worktree in [false, true] {
        for (branch_case, delete_branch, branches) in branch_answers(&persons) {
            for delete_folder in [None, Some(false), Some(true)] {
                let case = format!(
                    "delete_worktree={delete_worktree}, {branch_case}, delete_folder={delete_folder:?}"
                );
                let (mut engine, _tmp) = engine_with_external_agent(&persons);

                let answer = engine.apply_wire(WireCommand::DeleteSession {
                    session_id: "x1".to_string(),
                    delete_worktree,
                    delete_branch,
                    branches: branches.clone(),
                    delete_folder,
                });
                settle(&mut engine);

                let asked_to_remove = delete_worktree
                    || delete_folder == Some(true)
                    || asks_for_a_branch(delete_branch, branches.as_ref());
                let still_there = engine.sessions.iter().any(|s| s.id == "x1");
                assert_eq!(still_there, asked_to_remove, "{case}: {answer:?}");
                if asked_to_remove {
                    let text = format!("{answer:?}");
                    assert!(text.contains("worktree you made"), "{case}: {text}");
                }
                persons.assert_untouched(&case);
            }
        }
    }
}

/// A delete that asks for nothing of theirs removes dux's record only, and its
/// fate, its sentence and its operation record say the worktree and its
/// branch stay as the person's own, not as a worktree dux left on disk.
#[test]
fn a_delete_of_an_agent_in_the_persons_worktree_says_both_stay_as_theirs() {
    let persons = PersonsWorktree::new();
    let (mut engine, _tmp) = engine_with_external_agent(&persons);
    let facts = crate::wire::DeleteReportFacts::from_session(&engine.sessions[0], None);

    let outcome = engine.begin_delete_session_full(
        "x1",
        crate::engine::WorktreeOnDelete::Keep,
        &crate::branch_history::BranchDeleteRequest::unasked(),
        crate::engine::FolderOnDelete::Unasked,
    );
    let crate::engine::BeginDeleteSessionOutcome::Inline { removal } = outcome else {
        panic!("a record-only delete is inline: {outcome:?}");
    };
    let worktree_label = crate::home_path::shorten_home(&persons.worktree);
    assert_eq!(
        removal,
        crate::engine::WorktreeRemoval::KeptAsYours {
            worktree_label: worktree_label.clone()
        }
    );
    let sentence = crate::wire::delete_session_status_message(&facts, &removal);
    let said = sentence.message();
    assert!(
        said.starts_with("Deleted ")
            && said.ends_with(&format!(
                "agent \"x1-title\". Its worktree \"{worktree_label}\" and its branch \
                 \"mine\" stay as they are: you made them, and dux never removes either."
            )),
        "{said}"
    );
    let parts = crate::operations::agent_delete_parts(
        &facts.directory,
        &facts.branch_name,
        &facts.initial_branch,
        &removal,
    );
    assert_eq!(parts.len(), 2, "{parts:?}");
    for part in &parts {
        assert_eq!(
            part.outcome,
            crate::operations::PartOutcome::Kept,
            "{part:?}"
        );
        assert_eq!(
            part.reason.as_deref(),
            Some("a worktree you made, which dux never removes"),
            "{part:?}"
        );
    }
    persons.assert_untouched("a record-only delete");
}

/// A request to delete the branch while keeping the worktree is refused with a
/// sentence naming the branch and the worktree, and keeps the agent.
#[test]
fn a_request_to_delete_the_persons_branch_is_refused_with_a_sentence() {
    let persons = PersonsWorktree::new();
    let (mut engine, _tmp) = engine_with_external_agent(&persons);

    let outcome = engine.begin_delete_session_full(
        "x1",
        crate::engine::WorktreeOnDelete::Keep,
        &crate::branch_history::BranchDeleteRequest::from_legacy(Some(true)),
        crate::engine::FolderOnDelete::Unasked,
    );
    let crate::engine::BeginDeleteSessionOutcome::Refused { message } = outcome else {
        panic!("a branch delete is refused: {outcome:?}");
    };
    let worktree_label = crate::home_path::shorten_home(&persons.worktree);
    assert_eq!(
        message.message(),
        format!(
            "dux did not delete agent \"x1-title\": you asked for its branch \"mine\" to be \
             deleted too, but that branch is checked out in {worktree_label}, a worktree you \
             made, and dux never deletes its branch. Delete the agent without its branch; the \
             worktree and its branch stay as they are."
        )
    );
    assert!(engine.sessions.iter().any(|s| s.id == "x1"));
    assert_eq!(
        crate::engine::events::external_branch_delete_refusal(
            "x1-title",
            &persons.worktree.to_string_lossy(),
            ""
        )
        .message(),
        format!(
            "dux did not delete agent \"x1-title\": you asked for its branch to be deleted too, \
             but it runs in {worktree_label}, a worktree you made with no branch checked out, and \
             dux never deletes a branch of a worktree you made. Delete the agent without its \
             branch; the worktree stays as it is."
        ),
        "with no branch checked out, no empty branch name is printed"
    );
    settle(&mut engine);
    persons.assert_untouched("a refused branch delete");
}
