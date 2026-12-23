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
    assert_eq!(planned.agents.len(), 3, "{planned:?}");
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

/// A repository with one commit on `main`, the project `p1` over it, and a
/// worktree on a new branch `feat` holding a commit no other branch has.
fn repo_with_a_worktree(
    engine: &mut crate::engine::Engine,
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    let worktree = root.join("w-feat");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat",
            worktree.to_str().unwrap(),
        ],
    );
    commit(&worktree, "only on feat");
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    (repo, worktree)
}

/// An agent of `p1` on branch `feat` in `worktree`, made by `provenance`.
fn agent_in(id: &str, worktree: &Path, provenance: BranchProvenance) -> crate::model::AgentSession {
    let mut session = sample_session(id, "p1", "feat");
    let managed = session.workspace.as_managed_mut().unwrap();
    managed.worktree_path = worktree.to_str().unwrap().to_string();
    managed.branch_provenance = provenance;
    session
}

/// Only the last agent of a shared worktree removes it, with its own plan: the
/// first has no branch of its own to remove, and the second's branch, which
/// dux made, holds a commit found nowhere else, so the dialog counts it.
#[test]
fn a_shared_worktree_is_counted_by_the_plan_of_the_agent_that_removes_it() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    engine
        .sessions
        .push(agent_in("s1", &worktree, BranchProvenance::Adopted));
    engine
        .sessions
        .push(agent_in("s2", &worktree, BranchProvenance::CreatedByDux));
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &engine.project_delete_branches("p1"), &worktrees);

    let said: Vec<(&str, Option<u32>)> = lost
        .iter()
        .map(|agent| {
            (
                agent.session_id.as_str(),
                agent.lost.as_ref().ok().map(|lost| lost.count),
            )
        })
        .collect();
    assert_eq!(said, [("s2", Some(1))], "{lost:?}");
}

/// When git cannot say which branch the agent's worktree is on, dux cannot
/// tell whether the branch it made for the agent goes with the delete, and the
/// dialog says it could not count instead of saying nothing.
#[test]
fn a_branch_whose_origin_git_could_not_check_is_said_to_be_uncounted() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    let mut session = agent_in("s1", &worktree, BranchProvenance::CreatedByDux);
    session.created_at = chrono::Utc::now() - chrono::Duration::days(1);
    engine.sessions.push(session);
    std::fs::write(worktree.join(".git"), "gitdir: /nowhere/at/all\n").unwrap();
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &engine.project_delete_branches("p1"), &worktrees);

    assert_eq!(lost.len(), 1, "{lost:?}");
    assert_eq!(lost[0].session_id, "s1");
    assert!(lost[0].lost.is_err(), "{lost:?}");
}

/// An agent whose own delete is still looking for a mount when the project
/// goes is removed with that delete's answers: kept branches lose nothing.
#[test]
fn an_agents_own_delete_under_way_is_counted_by_its_own_answers() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    engine
        .sessions
        .push(agent_in("s1", &worktree, BranchProvenance::CreatedByDux));
    let keep = crate::branch_history::BranchDeleteRequest {
        current: crate::branch_history::BoxAnswer::Keep,
        others: crate::branch_history::BoxAnswer::Keep,
        offered: Vec::new(),
    };
    let outcome = engine.begin_delete_session_full(
        "s1",
        crate::engine::WorktreeOnDelete::Remove,
        &keep,
        crate::engine::FolderOnDelete::Unasked,
    );
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::Checking { .. }
        ),
        "{outcome:?}"
    );
    assert_eq!(engine.spine().projects[0].deletes_under_way, ["s1"]);
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &engine.project_delete_branches("p1"), &worktrees);

    assert!(lost.is_empty(), "{lost:?}");
}

/// When the agents' recorded branches cannot be read, dux cannot tell which
/// of them go, and the dialog says it could not count.
#[test]
fn branches_that_could_not_be_read_are_said_to_be_uncounted() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    engine
        .sessions
        .push(agent_in("s1", &worktree, BranchProvenance::CreatedByDux));
    let mut inputs = engine.project_delete_branches("p1");
    inputs.db_path = tmp.path().join("nowhere").join("sessions.sqlite3");
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &inputs, &worktrees);

    assert_eq!(lost.len(), 1, "{lost:?}");
    assert!(lost[0].lost.is_err(), "{lost:?}");
}

/// Agent `r` on branch `r` with a commit of its own, and agent `a` forked
/// from it on branch `a`, which holds that commit and nothing more; both
/// branches dux made. Returns the repository and the two worktrees.
fn a_forked_agent(
    engine: &mut crate::engine::Engine,
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    let (r, a) = (root.join("w-r"), root.join("w-a"));
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "r", r.to_str().unwrap()],
    );
    commit(&r, "only on r and a");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap(), "r"],
    );
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    for (id, path) in [("r", &r), ("a", &a)] {
        let mut session = sample_session(id, "p1", id);
        let managed = session.workspace.as_managed_mut().unwrap();
        managed.worktree_path = path.to_str().unwrap().to_string();
        managed.initial_branch = id.to_string();
        managed.branch_provenance = BranchProvenance::CreatedByDux;
        engine.sessions.push(session);
    }
    (repo, r, a)
}

/// What the project delete says it loses with agent `a`, by session id.
fn said_for_a(engine: &crate::engine::Engine, repo: &Path, a: &Path) -> Vec<(String, Option<u32>)> {
    let worktrees = ProjectWorktrees {
        removed: vec![a.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };
    project_lost_commits(repo, &engine.project_delete_branches("p1"), &worktrees)
        .into_iter()
        .map(|agent| (agent.session_id, agent.lost.ok().map(|lost| lost.count)))
        .collect()
}

/// Agent `r`'s own delete has left the list of agents and waits for its
/// program to end before it removes its worktree and branch: `r` is no
/// branch that stays, so `a`'s commit from it is lost with the project, and
/// `r`, whose loss its own delete already counted, has no line of its own.
#[test]
fn a_branch_whose_own_delete_waits_for_its_program_does_not_stay() {
    let (mut engine, tmp) = test_engine();
    let (repo, r, a) = a_forked_agent(&mut engine, tmp.path());
    engine.providers.insert(
        crate::ids::TabId::new("r-slot"),
        crate::engine::test_support::spawn_cat(&r),
    );
    let outcome = engine.begin_delete_session("r", crate::engine::WorktreeOnDelete::Remove, None);
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "{outcome:?}"
    );
    engine.finish_delete_session("r").unwrap();
    assert_eq!(engine.pending_group_removals.len(), 1, "the removal waits");
    assert_eq!(engine.spine().projects[0].deletes_under_way, ["r"]);

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(1))]);
    crate::engine::test_support::pump_until_removed(&mut engine).unwrap();
}

/// Agent `r`'s removal runs, held up by an operation in its worktree: `r`
/// is no branch that stays either.
#[test]
fn a_branch_whose_own_removal_runs_does_not_stay() {
    let (mut engine, tmp) = test_engine();
    let (repo, r, a) = a_forked_agent(&mut engine, tmp.path());
    let held = engine
        .removal_coordination
        .ops
        .hold(&r, crate::worktree_ops::WorktreeOpKind::Push)
        .unwrap();
    let outcome = engine.begin_delete_session("r", crate::engine::WorktreeOnDelete::Remove, None);
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "{outcome:?}"
    );
    engine.finish_delete_session("r").unwrap();
    assert!(engine.pending_deletions.contains("r"), "the removal runs");
    assert_eq!(engine.spine().projects[0].deletes_under_way, ["r"]);

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(1))]);
    // Still there: the removal has not reached it yet.
    git(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/r"]);
    drop(held);
    crate::engine::test_support::pump_until_removed(&mut engine).unwrap();
    assert_eq!(
        engine.spine().projects[0].deletes_under_way,
        Vec::<String>::new()
    );
}

/// When git cannot count the commits on a branch the delete removes, the
/// dialog says it could not count instead of a number.
#[test]
fn commits_git_cannot_count_are_said_to_be_uncounted() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    let unreadable = git(&repo, &["rev-parse", "refs/heads/feat"]);
    commit(&worktree, "on top of it");
    let object = repo
        .join(".git/objects")
        .join(&unreadable[..2])
        .join(&unreadable[2..]);
    let mut permissions = std::fs::metadata(&object).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o644);
    std::fs::set_permissions(&object, permissions).unwrap();
    std::fs::write(&object, "not an object").unwrap();
    engine
        .sessions
        .push(agent_in("s1", &worktree, BranchProvenance::CreatedByDux));
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };

    let lost = project_lost_commits(&repo, &engine.project_delete_branches("p1"), &worktrees);

    assert_eq!(lost.len(), 1, "{lost:?}");
    assert_eq!(lost[0].branches, vec!["feat".to_string()]);
    assert!(lost[0].lost.is_err(), "{lost:?}");
}

/// When git cannot list the branches that stay, nothing can be counted
/// against them, and the dialog says it could not count.
#[test]
fn branches_git_cannot_list_leave_the_commits_uncounted() {
    let (mut engine, tmp) = test_engine();
    let (repo, worktree) = repo_with_a_worktree(&mut engine, tmp.path());
    let feat = git(&repo, &["rev-parse", "refs/heads/feat"]);
    let plan = crate::branch_history::BranchPlan {
        delete: vec![crate::branch_history::PlannedDelete {
            role: crate::branch_history::BranchRole::Current,
            born_here: true,
            branch: crate::branch_history::PinnedBranch {
                name: "feat".to_string(),
                oid: feat,
            },
        }],
        ..crate::branch_history::BranchPlan::default()
    };
    let inputs = crate::branch_history::ProjectDeleteBranches {
        db_path: engine.paths.sessions_db_path.clone(),
        agents: vec![crate::branch_history::AgentDeleteBranches {
            session_id: "s1".to_string(),
            agent: "s1".to_string(),
            worktree: worktree.to_str().unwrap().to_string(),
            plan: crate::branch_history::PlanSource::Made(plan),
        }],
        leaving: Vec::new(),
    };
    let worktrees = ProjectWorktrees {
        removed: vec![worktree.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };
    std::fs::write(repo.join(".git/packed-refs"), "not a ref\n").unwrap();

    let lost = project_lost_commits(&repo, &inputs, &worktrees);

    assert_eq!(lost.len(), 1, "{lost:?}");
    assert_eq!(lost[0].branches, vec!["feat".to_string()]);
    assert!(lost[0].lost.is_err(), "{lost:?}");
}
