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

/// Whatever a delete of the agent asks for (its worktree, its branch, its
/// folder, in every combination), the person's worktree, its files, its
/// registration with git and its branch stay. A request to remove the
/// worktree or the folder is refused and keeps the agent; any other delete
/// removes dux's record only.
#[test]
fn deleting_an_agent_in_the_persons_worktree_removes_nothing_of_theirs() {
    let persons = PersonsWorktree::new();
    for delete_worktree in [false, true] {
        for (branch_case, delete_branch, branches) in branch_answers(&persons) {
            for delete_folder in [None, Some(false), Some(true)] {
                let case = format!(
                    "delete_worktree={delete_worktree}, {branch_case}, delete_folder={delete_folder:?}"
                );
                let (mut engine, _tmp) = test_engine();
                engine
                    .projects
                    .push(sample_project("p1", &persons.repo.to_string_lossy()));
                let mut session = sample_standalone_session("x1", "/unused");
                session.workspace = AgentWorkspace::External(ExternalWorkspace {
                    project_id: "p1".to_string(),
                    project_path: Some(persons.repo.to_string_lossy().into_owned()),
                    source_branch: "main".to_string(),
                    branch_name: "mine".to_string(),
                    initial_branch: "mine".to_string(),
                    worktree_path: persons.worktree.to_string_lossy().into_owned(),
                });
                engine.session_store.upsert_session(&session).unwrap();
                engine.sessions.push(session);

                let answer = engine.apply_wire(WireCommand::DeleteSession {
                    session_id: "x1".to_string(),
                    delete_worktree,
                    delete_branch,
                    branches: branches.clone(),
                    delete_folder,
                });
                while let Ok(event) = engine.worker_rx.try_recv() {
                    let _ = engine.process_worker_event(event);
                }

                let asked_to_remove = delete_worktree || delete_folder == Some(true);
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
