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
    let asked_before = engine.spine().projects[0].delete_question.clone();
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
    assert_ne!(engine.spine().projects[0].delete_question, asked_before);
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
    let asked_before = engine.spine().projects[0].delete_question.clone();
    crate::engine::test_support::record_agents_worktrees(&engine);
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
    assert_ne!(engine.spine().projects[0].delete_question, asked_before);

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
    crate::engine::test_support::record_agents_worktrees(&engine);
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
    let asked_while_it_runs = engine.spine().projects[0].delete_question.clone();

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(1))]);
    // Still there: the removal has not reached it yet.
    git(&repo, &["rev-parse", "--verify", "--quiet", "refs/heads/r"]);
    drop(held);
    crate::engine::test_support::pump_until_removed(&mut engine).unwrap();
    assert_ne!(
        engine.spine().projects[0].delete_question,
        asked_while_it_runs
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
            birth_rule: None,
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
        undecided: Vec::new(),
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

/// Two dux projects over one repository: `p2`'s checkout is a worktree of
/// `p1`'s. Agent `r` of `p2` has a removal running that deletes its branch,
/// and agent `a` of `p1` was forked from it: `r` is no branch that stays for
/// `p1`'s delete either, since branches belong to the whole repository.
#[test]
fn a_branch_another_project_of_the_repository_is_removing_does_not_stay() {
    let (mut engine, tmp) = test_engine();
    let (repo, r, a) = a_forked_agent(&mut engine, tmp.path());
    let second = tmp.path().join("second-checkout");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            second.to_str().unwrap(),
        ],
    );
    engine
        .projects
        .push(sample_project("p2", second.to_str().unwrap()));
    let session = engine
        .sessions
        .iter_mut()
        .find(|session| session.id == "r")
        .unwrap();
    session.workspace.as_managed_mut().unwrap().project_id = "p2".to_string();
    let held = engine
        .removal_coordination
        .ops
        .hold(&r, crate::worktree_ops::WorktreeOpKind::Push)
        .unwrap();
    crate::engine::test_support::record_agents_worktrees(&engine);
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

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(1))]);
    drop(held);
    crate::engine::test_support::pump_until_removed(&mut engine).unwrap();
}

/// The worktree manager removes the worktree of branch `r`, which dux made
/// and no agent holds, with its branch, held up by an operation in it; agent
/// `a` was forked from `r`: `r` is no branch that stays for the project delete.
#[test]
fn a_branch_the_worktree_manager_is_removing_does_not_stay() {
    let (mut engine, tmp) = test_engine();
    engine.config.removal_wait_seconds = 60;
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let r = crate::engine::test_support::agent_worktree(&mut engine, tmp.path(), &repo, "r");
    engine.sessions.retain(|session| session.id != "s-r");
    commit(&r, "only on r and a");
    let a = tmp.path().join("w-a");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap(), "r"],
    );
    let mut session = sample_session("a", "p1", "a");
    session.workspace.as_managed_mut().unwrap().worktree_path = a.to_str().unwrap().to_string();
    engine.sessions.push(session);
    let held = engine
        .removal_coordination
        .ops
        .hold(&r, crate::worktree_ops::WorktreeOpKind::Push)
        .unwrap();
    let admission = engine
        .admit_manager_removal(
            "p1",
            &r,
            crate::worktree_manager::RemovalAsked::Duxs(
                crate::worktree_manager::BranchRemoval::Delete,
            ),
        )
        .expect("known project");
    let crate::worktree_manager::RemovalAdmission::Admitted(removal) = admission else {
        panic!("the free worktree was not admitted");
    };
    let running = std::thread::spawn(move || removal.run());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while engine.project_delete_branches("p1").leaving.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the manager's removal of {} never counted its branch as going",
            r.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(1))]);
    drop(held);
    let outcome = running.join().unwrap();
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(engine.project_delete_branches("p1").leaving, Vec::new());
}

/// A removal in another repository deletes a branch that happens to be
/// called `r` as well: `p1`'s own `r` stays, and `a` loses nothing.
#[test]
fn a_branch_of_the_same_name_removed_in_another_repository_stays() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent(&mut engine, tmp.path());
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "init");
    let theirs = tmp.path().join("w-other-r");
    git(
        &other,
        &["worktree", "add", "-q", "-b", "r", theirs.to_str().unwrap()],
    );
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));
    let mut session = sample_session("r2", "p2", "r");
    session.workspace.as_managed_mut().unwrap().worktree_path =
        theirs.to_str().unwrap().to_string();
    engine.sessions.push(session);
    let held = engine
        .removal_coordination
        .ops
        .hold(&theirs, crate::worktree_ops::WorktreeOpKind::Push)
        .unwrap();
    crate::engine::test_support::record_agents_worktrees(&engine);
    engine.begin_delete_session("r2", crate::engine::WorktreeOnDelete::Remove, None);
    engine.finish_delete_session("r2").unwrap();
    assert!(engine.pending_deletions.contains("r2"), "the removal runs");

    assert_eq!(said_for_a(&engine, &repo, &a), [("a".to_string(), Some(0))]);
    drop(held);
    crate::engine::test_support::pump_until_removed(&mut engine).unwrap();
}

/// Project `p2` is on a repository of its own: once dux has learned which
/// repository each project is on, a create in `p2` and the delete of `p2`'s
/// agent leave the question `p1`'s delete asks as it was, so an open dialog
/// does not ask git again for as long as they run.
#[test]
fn a_create_and_a_delete_in_another_repository_leave_the_question_as_it_was() {
    let (mut engine, tmp) = test_engine();
    let _ = a_forked_agent(&mut engine, tmp.path());
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "init");
    let theirs = tmp.path().join("w-other-r");
    git(
        &other,
        &["worktree", "add", "-q", "-b", "r", theirs.to_str().unwrap()],
    );
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));
    let mut session = sample_session("r2", "p2", "r");
    session.workspace.as_managed_mut().unwrap().worktree_path =
        theirs.to_str().unwrap().to_string();
    engine.sessions.push(session);
    let asked = engine.project_delete_question("p1");

    engine.note_create_started("op-elsewhere", Some("p2"), None);
    let outcome = engine.begin_delete_session_full(
        "r2",
        crate::engine::WorktreeOnDelete::Remove,
        &crate::branch_history::BranchDeleteRequest::unasked(),
        crate::engine::FolderOnDelete::Unasked,
    );

    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::Checking { .. }
        ),
        "{outcome:?}"
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while engine.project_delete_question("p1") != asked {
        assert!(
            std::time::Instant::now() < deadline,
            "dux never learned the create and the delete are in another repository"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_ne!(
        engine.project_delete_question("p2").branches.undecided,
        Vec::new(),
        "p2's own question holds them"
    );
}

/// Project `p2`'s checkout was a repository of its own when dux learned it,
/// and has since become a worktree of `p1`'s repository without dux being
/// told: a deletion under way there that deletes `r` counts `r` as going, so
/// `a`'s commit, which only `r` holds besides it, is counted as lost.
#[test]
fn a_deletion_in_a_checkout_that_became_the_projects_worktree_counts_its_branch_as_going() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent(&mut engine, tmp.path());
    engine.sessions.retain(|session| session.id != "r");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "init");
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));
    for checkout in [&repo, &other] {
        crate::known_repositories::learn(checkout);
    }
    wait_until_learned(&[&repo, &other]);
    std::fs::remove_dir_all(&other).unwrap();
    git(
        &repo,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    let _deleting = engine.removal_coordination.ops.admit_branch_delete(
        &other,
        crate::worktree_ops::BranchesGoing::Named(vec!["r".to_string()]),
    );

    let said = answers_for_a(&engine, &repo, &a);

    assert_eq!(said, [("a".to_string(), Ok(1))]);
}

/// Waits until dux has learned the repository at each of `checkouts`.
fn wait_until_learned(checkouts: &[&Path]) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while checkouts
        .iter()
        .any(|checkout| crate::known_repositories::learned(checkout).is_none())
    {
        assert!(
            std::time::Instant::now() < deadline,
            "dux never learned the repositories"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// A repository of its own at `root`/`name`, with one commit.
fn a_repository(root: &Path, name: &str) -> std::path::PathBuf {
    let repo = root.join(name);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    repo
}

/// Project `p2`'s checkout was a repository of its own when dux learned it,
/// and has since become a worktree of `p1`'s repository with no project added
/// or removed: once what dux learned is older than
/// [`crate::folder_wait::SILENT_AFTER`], a deletion that starts there changes
/// the question `p1`'s delete asks, so an open dialog asks git again.
#[test]
fn a_deletion_in_a_checkout_learned_long_ago_changes_the_question() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, _a) = a_forked_agent(&mut engine, tmp.path());
    let other = a_repository(tmp.path(), "other");
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));
    for checkout in [&repo, &other] {
        crate::known_repositories::learn(checkout);
    }
    wait_until_learned(&[&repo, &other]);
    let asked = engine.project_delete_question("p1");
    std::fs::remove_dir_all(&other).unwrap();
    git(
        &repo,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    let _deleting = engine.removal_coordination.ops.admit_branch_delete(
        &other,
        crate::worktree_ops::BranchesGoing::Named(vec!["r".to_string()]),
    );
    assert_eq!(
        engine.project_delete_question("p1"),
        asked,
        "what dux learned lately keeps the deletion out"
    );

    for checkout in [&repo, &other] {
        crate::known_repositories::age(checkout, crate::folder_wait::SILENT_AFTER);
    }

    assert_ne!(engine.project_delete_question("p1"), asked);
}

/// Building the workspace has git asked which repository a checkout is of
/// only while a deletion is registered in a checkout other than a project's
/// own, and then only about that checkout and the project's.
#[test]
fn the_workspace_asks_git_about_checkouts_only_for_a_deletion_elsewhere() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, _a) = a_forked_agent(&mut engine, tmp.path());
    let other = a_repository(tmp.path(), "other");
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));

    for _ in 0..3 {
        let _ = engine.spine();
    }
    assert_eq!(
        crate::known_repositories::asked_under(tmp.path()),
        std::collections::BTreeSet::new(),
        "git was asked with nothing registered"
    );

    let _deleting = engine.removal_coordination.ops.admit_branch_delete(
        &other,
        crate::worktree_ops::BranchesGoing::Named(vec!["r".to_string()]),
    );
    for _ in 0..3 {
        let _ = engine.spine();
    }

    assert_eq!(
        crate::known_repositories::asked_under(tmp.path()),
        [repo, other].into_iter().collect()
    );
}

/// What dux learned of a deletion's checkout and the project's, once older
/// than [`crate::folder_wait::SILENT_AFTER`], has git asked again the next
/// time the question is asked, without the question waiting for it.
#[test]
fn a_stale_answer_is_asked_again_in_the_background_when_next_needed() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, _a) = a_forked_agent(&mut engine, tmp.path());
    let other = a_repository(tmp.path(), "other");
    engine
        .projects
        .push(sample_project("p2", other.to_str().unwrap()));
    let _deleting = engine.removal_coordination.ops.admit_branch_delete(
        &other,
        crate::worktree_ops::BranchesGoing::Named(vec!["r".to_string()]),
    );
    let _ = engine.project_delete_question("p1");
    wait_until_learned(&[&repo, &other]);
    let mut hangs = crate::folder_wait::GitHangs::at(&other);
    for checkout in [&repo, &other] {
        crate::known_repositories::age(checkout, crate::folder_wait::SILENT_AFTER);
    }

    let _ = engine.project_delete_question("p1");

    hangs.wait_for_git();
}

/// Adding a project forgets which repository dux learned is at its folder.
#[test]
fn adding_a_project_forgets_the_repository_learned_at_its_folder() {
    let (mut engine, tmp) = test_engine();
    let repo = a_repository(tmp.path(), "repo");
    crate::known_repositories::learn(&repo);
    wait_until_learned(&[&repo]);

    let _ = engine.process_project_persistence_completed(
        crate::worker::ProjectPersistenceAction::Add {
            project: Box::new(sample_project("p1", repo.to_str().unwrap())),
            status_message: "Added project p1 to workspace.".to_string().into(),
        },
        Ok(()),
        None,
    );

    assert_eq!(crate::known_repositories::learned(&repo), None);
}

/// A config reload that drops one project and adds another forgets which
/// repository dux learned is at each of their folders.
#[test]
fn a_config_reload_forgets_the_repository_learned_at_a_project_it_adds_or_drops() {
    let _guard = crate::logger::level_test_guard();
    let (mut engine, tmp) = test_engine();
    let (dropped, added) = (
        a_repository(tmp.path(), "dropped"),
        a_repository(tmp.path(), "added"),
    );
    engine
        .projects
        .push(sample_project("p1", dropped.to_str().unwrap()));
    for checkout in [&dropped, &added] {
        crate::known_repositories::learn(checkout);
    }
    wait_until_learned(&[&dropped, &added]);
    engine.reloaded_projects = Some(crate::engine::ReloadProjects {
        at_start: engine.projects.clone(),
        built: Some(vec![sample_project("p2", added.to_str().unwrap())]),
        silent: Vec::new(),
    });

    engine
        .apply_reloaded_config(engine.config.clone())
        .expect("the reload applies");

    assert_eq!(
        engine
            .projects
            .iter()
            .map(|project| project.id.as_str())
            .collect::<Vec<_>>(),
        ["p2"]
    );
    assert_eq!(crate::known_repositories::learned(&dropped), None);
    assert_eq!(crate::known_repositories::learned(&added), None);
}

/// Removing a project forgets which repository dux learned is at its folder,
/// so a project added there later is learned afresh.
#[test]
fn removing_a_project_forgets_the_repository_learned_at_its_folder() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, _a) = a_forked_agent(&mut engine, tmp.path());
    crate::known_repositories::learn(&repo);
    wait_until_learned(&[&repo]);

    engine.remove_project_from_runtime("p1");

    assert_eq!(crate::known_repositories::learned(&repo), None);
}

/// The browser's Delete project dialog asks git again when the project's
/// `delete_question` in the workspace dux sends changes: it is the digest of
/// the question the terminal UI compares, and changes with it.
#[test]
fn the_workspace_sends_the_questions_digest_as_delete_question() {
    let (mut engine, tmp) = test_engine();
    let _ = a_forked_agent(&mut engine, tmp.path());
    let sent = |engine: &crate::engine::Engine| {
        let spine = serde_json::to_value(engine.spine()).unwrap();
        spine["projects"][0]["delete_question"]
            .as_str()
            .expect("the project carries delete_question")
            .to_string()
    };
    let before = sent(&engine);
    assert_eq!(before, engine.project_delete_question("p1").digest());

    engine.note_create_started("op-new", Some("p1"), None);

    let after = sent(&engine);
    assert_ne!(after, before);
    assert_eq!(after, engine.project_delete_question("p1").digest());
}

/// The worktree manager's removal of `r`'s worktree with its branch changes
/// the question `p1`'s delete asks each time it names the branch it deletes,
/// and again when it names another.
#[test]
fn the_question_changes_when_the_worktree_managers_removal_names_another_branch() {
    let (mut engine, tmp) = test_engine();
    let (_repo, r, _a) = a_free_worktree_and_a_fork_of_it(&mut engine, tmp.path());
    let crate::worktree_manager::RemovalAdmission::Admitted(removal) = engine
        .admit_manager_removal(
            "p1",
            &r,
            crate::worktree_manager::RemovalAsked::Duxs(
                crate::worktree_manager::BranchRemoval::Delete,
            ),
        )
        .expect("known project")
    else {
        panic!("the free worktree was not admitted");
    };
    let ticket = removal.branch.as_ref().expect("the branch is asked for");
    ticket.names(Some("r"));
    let naming_r = engine.project_delete_question("p1").digest();

    ticket.names(Some("s"));

    assert_ne!(engine.project_delete_question("p1").digest(), naming_r);
}

/// [`a_forked_agent`], with agent `r` moved to project `p2`, whose checkout
/// is a worktree of `p1`'s repository: two dux projects on one repository.
fn a_forked_agent_of_another_project(
    engine: &mut crate::engine::Engine,
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let (repo, r, a) = a_forked_agent(engine, root);
    let second = root.join("second-checkout");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            second.to_str().unwrap(),
        ],
    );
    engine
        .projects
        .push(sample_project("p2", second.to_str().unwrap()));
    let session = engine
        .sessions
        .iter_mut()
        .find(|session| session.id == "r")
        .unwrap();
    session.workspace.as_managed_mut().unwrap().project_id = "p2".to_string();
    (repo, r, a)
}

/// What the project delete of `p1` says it loses with agent `a`, by session
/// id: its count, or why dux could not count.
fn answers_for_a(
    engine: &crate::engine::Engine,
    repo: &Path,
    a: &Path,
) -> Vec<(String, Result<u32, String>)> {
    let worktrees = ProjectWorktrees {
        removed: vec![a.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };
    project_lost_commits(repo, &engine.project_delete_branches("p1"), &worktrees)
        .into_iter()
        .map(|agent| (agent.session_id, agent.lost.map(|lost| lost.count)))
        .collect()
}

/// The reason `said` gives for agent `a` alone, as it could not count.
fn uncounted_reason(said: &[(String, Result<u32, String>)]) -> &str {
    match said {
        [(id, Err(reason))] if id == "a" => reason,
        _ => panic!("a count of 0 says r stays: {said:?}"),
    }
}

/// Agent `r` of project `p2`, on the same repository, has a delete still
/// looking for a mount, which has not yet decided which of `r`'s branches go:
/// `p1`'s delete does not count `r` as staying, so it says it could not count
/// `a`'s commits instead of none, and its question changes once the look ends.
#[test]
fn a_delete_of_another_project_still_looking_for_a_mount_leaves_the_count_open() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent_of_another_project(&mut engine, tmp.path());
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(0))],
        "r stays for now"
    );
    let asked_before = engine.project_delete_branches("p1");
    let digest_before = engine.project_delete_question("p1").digest();
    let outcome = engine.begin_delete_session_full(
        "r",
        crate::engine::WorktreeOnDelete::Remove,
        &crate::branch_history::BranchDeleteRequest::unasked(),
        crate::engine::FolderOnDelete::Unasked,
    );
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::Checking { .. }
        ),
        "{outcome:?}"
    );

    let said = answers_for_a(&engine, &repo, &a);

    let reason = uncounted_reason(&said);
    assert!(reason.contains("another delete"), "{reason}");
    assert_ne!(engine.project_delete_branches("p1"), asked_before);
    let p1 = engine.spine().projects.into_iter().find(|p| p.id == "p1");
    assert_ne!(p1.unwrap().delete_question, digest_before);
}

/// Project `p2`, on the same repository, is being deleted and still looks
/// for mounts in its agents' worktrees: the branches of `r` that it may
/// remove are not counted as staying either.
#[test]
fn a_project_delete_still_looking_for_mounts_leaves_the_count_open() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent_of_another_project(&mut engine, tmp.path());
    let _ = engine.delete_project_with_worktrees("p2", "p2-name");
    assert!(engine.project_is_being_deleted("p2"));

    let said = answers_for_a(&engine, &repo, &a);

    let reason = uncounted_reason(&said);
    assert!(reason.contains("another delete"), "{reason}");
}

/// A removal under way deletes branch `r` of another repository, where git
/// hangs though the folder answers: the project delete does not wait on that
/// git without end, and, as it cannot tell which repository the removal is
/// in, counts `r` as going, saying more is lost rather than less.
#[test]
fn a_removal_in_a_folder_where_git_hangs_counts_its_branches_as_going() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent(&mut engine, tmp.path());
    engine.sessions.retain(|session| session.id != "r");
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    commit(&other, "init");
    let mut inputs = engine.project_delete_branches("p1");
    inputs.leaving = vec![crate::branch_history::Leaving {
        repo: other.clone(),
        branches: vec!["r".to_string()],
    }];
    let worktrees = ProjectWorktrees {
        removed: vec![a.to_str().unwrap().to_string()],
        ..ProjectWorktrees::default()
    };
    let hangs = crate::folder_wait::GitHangs::at(&other);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(project_lost_commits(&repo, &inputs, &worktrees));
    });

    let answered = rx.recv_timeout(std::time::Duration::from_secs(30));

    drop(hangs);
    let lost = answered.expect("the count waited on the git that hangs");
    let said: Vec<(&str, Option<u32>)> = lost
        .iter()
        .map(|agent| {
            (
                agent.session_id.as_str(),
                agent.lost.as_ref().ok().map(|lost| lost.count),
            )
        })
        .collect();
    assert_eq!(said, [("a", Some(1))], "{lost:?}");
}

/// The worktree manager's removal of `r`'s worktree, with its branch, waits on
/// an operation there while someone switches the worktree to a new branch `s`
/// that holds agent `a`'s commit: the removal deletes `s`, so while it does,
/// `s` is no branch that stays and `a`'s commit is counted as lost.
#[test]
fn the_worktree_managers_removal_counts_the_branch_it_really_deletes() {
    use std::os::unix::fs::PermissionsExt as _;
    let (mut engine, tmp) = test_engine();
    engine.config.removal_wait_seconds = 60;
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let r = crate::engine::test_support::agent_worktree(&mut engine, tmp.path(), &repo, "r");
    engine.sessions.retain(|session| session.id != "s-r");
    let a = tmp.path().join("w-a");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap()],
    );
    commit(&a, "only on a");
    let mut session = sample_session("a", "p1", "a");
    session.workspace.as_managed_mut().unwrap().worktree_path = a.to_str().unwrap().to_string();
    engine.sessions.push(session);
    let held = engine
        .removal_coordination
        .ops
        .hold(&r, crate::worktree_ops::WorktreeOpKind::Push)
        .unwrap();
    let crate::worktree_manager::RemovalAdmission::Admitted(removal) = engine
        .admit_manager_removal(
            "p1",
            &r,
            crate::worktree_manager::RemovalAsked::Duxs(
                crate::worktree_manager::BranchRemoval::Delete,
            ),
        )
        .expect("known project")
    else {
        panic!("the free worktree was not admitted");
    };
    let running = std::thread::spawn(move || removal.run());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while engine.project_delete_branches("p1").leaving.is_empty() {
        assert!(std::time::Instant::now() < deadline, "r was never noted");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    git(&r, &["switch", "-q", "-c", "s", "a"]);
    // git holds the deletion of `s` until the test has looked.
    let (deleting, go_on) = (tmp.path().join("deleting-s"), tmp.path().join("go-on"));
    let hook = repo.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q ' refs/heads/s$' || exit 0\n\
             touch '{}'\ni=0\nwhile [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); \
             done\n",
            deleting.display(),
            go_on.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    drop(held);
    while !deleting.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the removal never deleted s"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let said = said_for_a(&engine, &repo, &a);

    std::fs::write(&go_on, "").unwrap();
    let outcome = running.join().unwrap();
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(said, [("a".to_string(), Some(1))]);
}

/// A repository whose worktree `r` dux made, with a commit, no agent holds,
/// and agent `a` of `p1` forked from it on branch `a`. Returns the repository
/// and the two worktrees.
fn a_free_worktree_and_a_fork_of_it(
    engine: &mut crate::engine::Engine,
    root: &Path,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo, "init");
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let r = crate::engine::test_support::agent_worktree(engine, root, &repo, "r");
    engine.sessions.retain(|session| session.id != "s-r");
    commit(&r, "only on r and a");
    let a = root.join("w-a");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "a", a.to_str().unwrap(), "r"],
    );
    let mut session = sample_session("a", "p1", "a");
    session.workspace.as_managed_mut().unwrap().worktree_path = a.to_str().unwrap().to_string();
    engine.sessions.push(session);
    (repo, r, a)
}

/// The worktree manager's removal of `r`'s worktree with its branch is
/// admitted and has not yet asked git which branch it deletes: from that
/// moment `r` is not counted as staying, so the delete of `p1` says it could
/// not count `a`'s commit rather than none; once the removal ends, `r` stays.
#[test]
fn the_worktree_managers_removal_leaves_the_count_open_from_its_admission() {
    let (mut engine, tmp) = test_engine();
    let (repo, r, a) = a_free_worktree_and_a_fork_of_it(&mut engine, tmp.path());
    let asked_before = engine.project_delete_question("p1").digest();
    let crate::worktree_manager::RemovalAdmission::Admitted(removal) = engine
        .admit_manager_removal(
            "p1",
            &r,
            crate::worktree_manager::RemovalAsked::Duxs(
                crate::worktree_manager::BranchRemoval::Delete,
            ),
        )
        .expect("known project")
    else {
        panic!("the free worktree was not admitted");
    };

    let said = answers_for_a(&engine, &repo, &a);

    let reason = uncounted_reason(&said).to_string();
    assert!(reason.contains("another delete"), "{reason}");
    assert_ne!(engine.project_delete_question("p1").digest(), asked_before);
    drop(removal);
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(0))]
    );
    assert_eq!(engine.project_delete_question("p1").digest(), asked_before);
}

/// An agent is being created in `p1`'s repository on a branch dux does not
/// know yet: its new branch, `r` here, holds `a`'s commit and goes again if
/// the create fails, so the delete of `p1` says it could not count `a`'s
/// commit rather than none until the create has ended.
#[test]
fn a_create_under_way_in_the_repository_leaves_the_count_open() {
    let (mut engine, tmp) = test_engine();
    let (repo, _r, a) = a_forked_agent(&mut engine, tmp.path());
    engine.sessions.retain(|session| session.id != "r");
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(0))]
    );
    engine.note_create_started("op-new", Some("p1"), None);

    let said = answers_for_a(&engine, &repo, &a);

    let reason = uncounted_reason(&said).to_string();
    assert!(reason.contains("being created"), "{reason}");
    engine.note_create_finished("op-new");
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(0))]
    );
}

/// Makes git in `repo` stop when it is about to delete any branch, until the
/// test lets it go on: answers the file that appears when it stops and the
/// file that lets it go on.
fn pause_branch_deletions(repo: &Path, root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let (deleting, go_on) = (root.join("deleting-a-branch"), root.join("go-on"));
    let hook = repo.join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
             grep -q '^[0-9a-f]* 0\\{{40\\}} refs/heads/' || exit 0\n\
             touch '{}'\ni=0\nwhile [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); \
             done\n",
            deleting.display(),
            go_on.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    (deleting, go_on)
}

/// A fork of agent `a` fails after git made its worktree and branch, which
/// hold `a`'s commit, and takes them back: the fork's branch, which dux knows
/// from the request, counts as going until the create has ended, so while the
/// rollback deletes it the delete of `p1` counts `a`'s commit as lost, as it
/// does before and after.
#[test]
fn a_failed_creates_rollback_counts_the_branch_it_made_as_going() {
    let (mut engine, tmp) = test_engine();
    let (repo, a) = repo_with_a_worktree(&mut engine, tmp.path());
    let mut session = agent_in("a", &a, BranchProvenance::CreatedByDux);
    session.workspace.as_managed_mut().unwrap().initial_branch = "feat".to_string();
    engine.sessions.push(session.clone());
    // A variable name the environment refuses, which fails the create after
    // its worktree exists.
    engine.projects[0]
        .env
        .insert("NOT A VALID NAME".to_string(), "x".to_string());
    let project = engine.projects[0].clone();
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(1))]
    );
    let (deleting, go_on) = pause_branch_deletions(&repo, tmp.path());
    engine
        .apply(crate::engine::Command::DispatchCreateAgentRequest {
            request: Box::new(crate::worker::CreateAgentRequest::ForkSession {
                project,
                source_session: Box::new(session),
                source_label: "a".to_string(),
                custom_name: Some("forked".to_string()),
            }),
            busy_message: "Creating...".to_string().into(),
            term_size: (24, 80),
        })
        .expect("the dispatch is accepted");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !deleting.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the failed create never deleted its branch"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let said = answers_for_a(&engine, &repo, &a);

    std::fs::write(&go_on, "").unwrap();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let event = engine
            .worker_rx
            .recv_timeout(remaining)
            .expect("the create settles in time");
        let settled = matches!(
            event,
            crate::worker::WorkerEvent::AgentLaunchFailed(_)
                | crate::worker::WorkerEvent::CreateAgentFailed { .. }
        );
        engine.process_worker_event(event);
        if settled {
            break;
        }
    }
    assert_eq!(said, [("a".to_string(), Ok(1))]);
    assert_eq!(
        answers_for_a(&engine, &repo, &a),
        [("a".to_string(), Ok(1))]
    );
}

/// git hangs in the project's own repository, though its folder answers: the
/// whole look at a delete removing two agents' worktrees ends within its one
/// time limit, however many reads it has to make, and says for each agent
/// that dux did not finish looking in time, as is true of the reads it never
/// started too.
#[test]
fn a_look_in_a_repository_where_git_hangs_ends_and_says_why() {
    let (mut engine, tmp) = test_engine();
    let (repo, first) = repo_with_a_worktree(&mut engine, tmp.path());
    let second = tmp.path().join("w-second");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "second",
            second.to_str().unwrap(),
        ],
    );
    commit(&second, "only on second");
    let agent =
        |id: &str, worktree: &Path, branch: &str| crate::branch_history::AgentDeleteBranches {
            session_id: id.to_string(),
            agent: id.to_string(),
            worktree: worktree.to_str().unwrap().to_string(),
            plan: crate::branch_history::PlanSource::Made(crate::branch_history::BranchPlan {
                delete: vec![crate::branch_history::PlannedDelete {
                    role: crate::branch_history::BranchRole::Current,
                    born_here: true,
                    branch: crate::branch_history::PinnedBranch {
                        name: branch.to_string(),
                        oid: git(&repo, &["rev-parse", &format!("refs/heads/{branch}")]),
                    },
                    birth_rule: None,
                }],
                ..crate::branch_history::BranchPlan::default()
            }),
        };
    let mut inputs = engine.project_delete_branches("p1");
    inputs.agents = vec![agent("s1", &first, "feat"), agent("s2", &second, "second")];
    let worktrees = ProjectWorktrees {
        removed: vec![
            first.to_str().unwrap().to_string(),
            second.to_str().unwrap().to_string(),
        ],
        ..ProjectWorktrees::default()
    };
    let limit = std::time::Duration::from_secs(3);
    let hangs = crate::folder_wait::GitHangs::at(&repo);
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    std::thread::spawn(move || {
        // A shorter limit than the question's own, which a mark taken inside
        // keeps.
        let _limit = crate::git::reads_limited_to(limit);
        let _ = tx.send(crate::branch_history::project_delete_look(
            &repo, worktrees, &inputs,
        ));
    });

    let answered = rx.recv_timeout(std::time::Duration::from_secs(60));

    let took = started.elapsed();
    drop(hangs);
    let (_, lost) = answered.expect("the look waited on the git that hangs");
    assert_eq!(lost.len(), 2, "{lost:?}");
    for agent in &lost {
        let reason = agent.lost.as_ref().expect_err("nothing was counted");
        assert_eq!(reason, "dux did not finish looking within 3 seconds");
    }
    assert!(
        took < limit + std::time::Duration::from_secs(2),
        "the count took {took:?} under a limit of {limit:?}"
    );
}
