//! What a project delete says it loses in commits with its agents' branches.

use std::path::Path;

use crate::branch_history::project_lost_commits;
use crate::engine::test_support::{sample_project, sample_session, test_engine};
use crate::model::BranchProvenance;
use crate::project_prose::ProjectWorktrees;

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

fn commit(dir: &Path, message: &str) {
    git(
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
}

/// The delete removes the branch dux made with its worktree, and counts the
/// commits on it that no branch that stays holds; a branch dux did not make
/// stays and loses nothing, and a worktree the delete keeps is not counted.
#[test]
fn a_project_delete_counts_the_commits_only_the_branches_it_removes_hold() {
    let (mut engine, tmp) = test_engine();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    let worktree = |name: &str| {
        let path = tmp.path().join(format!("w-{name}"));
        git(
            &repo,
            &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()],
        );
        path
    };
    let (made, adopted, kept) = (worktree("made"), worktree("adopted"), worktree("kept"));
    commit(&made, "one");
    // A branch that stays holds the first of the two commits.
    git(&repo, &["branch", "keeper", "made"]);
    commit(&made, "two");
    commit(&adopted, "adopted work");
    commit(&kept, "kept work");

    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    for (id, branch, path, provenance) in [
        ("s1", "made", &made, BranchProvenance::CreatedByDux),
        ("s2", "adopted", &adopted, BranchProvenance::Adopted),
        ("s3", "kept", &kept, BranchProvenance::CreatedByDux),
    ] {
        let mut session = sample_session(id, "p1", branch);
        let managed = session.workspace.as_managed_mut().unwrap();
        managed.worktree_path = path.to_str().unwrap().to_string();
        managed.branch_provenance = provenance;
        engine.sessions.push(session);
    }
    let planned = engine.project_delete_branches("p1");
    assert_eq!(planned.len(), 3, "{planned:?}");
    let worktrees = ProjectWorktrees {
        removed: vec![
            made.to_str().unwrap().to_string(),
            adopted.to_str().unwrap().to_string(),
        ],
        holding_others: vec![kept.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &planned, &worktrees);

    assert_eq!(lost.len(), 1, "{lost:?}");
    assert_eq!(lost[0].session_id, "s1");
    assert_eq!(lost[0].agent, "s1-title");
    assert_eq!(lost[0].branches, vec!["made".to_string()]);
    let counted = lost[0].lost.as_ref().expect("git counted");
    assert_eq!(counted.count, 1, "only the commit no other branch holds");
    assert!(!counted.has_remote_refs);
}
