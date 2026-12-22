//! An agent in a git worktree the person made has the branch features a
//! project's agent has: push, pull, branch sync, pull-request detection, the
//! Changes pane, the project's environment and its startup command, each only
//! while the folder is still a worktree of the project's repository.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::engine::test_support::{sample_project, sample_standalone_session, test_engine};
use crate::engine::{Engine, STANDALONE_ADD_AS_PROJECT_REMEDY};
use crate::git::FolderRepoStatus;
use crate::model::{AgentWorkspace, ExternalWorkspace};
use crate::wire::WireCommand;
use crate::worker::WorkerEvent;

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

/// What `git` prints in `dir`, or an empty string when it fails.
fn git_or_empty(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::test_support::git_command()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A project's repository with a bare origin, and a worktree the person added
/// by hand outside dux's folder, on branch `mine`.
struct Persons {
    _root: tempfile::TempDir,
    repo: PathBuf,
    origin: PathBuf,
    worktree: PathBuf,
}

impl Persons {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "test"]);
        git(&repo, &["config", "user.email", "t@t"]);
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let origin = root.path().join("origin.git");
        git(
            root.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        git(
            &repo,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git(&repo, &["push", "-q", "origin", "main"]);
        let worktree = root.path().join("elsewhere").join("repo-mine");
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
        let worktree = std::fs::canonicalize(&worktree).unwrap();
        Self {
            _root: root,
            repo,
            origin,
            worktree,
        }
    }

    /// An engine holding project `p1` at the repository and agent `x1` in the
    /// person's worktree, with no title, so it is named by its branch.
    fn engine(&self) -> (Engine, crate::test_scratch::ScratchDir) {
        let (mut engine, tmp) = test_engine();
        engine
            .projects
            .push(sample_project("p1", &self.repo.to_string_lossy()));
        let mut session = sample_standalone_session("x1", "/unused");
        session.title = None;
        session.workspace = AgentWorkspace::External(ExternalWorkspace {
            project_id: "p1".to_string(),
            project_path: Some(self.repo.to_string_lossy().into_owned()),
            source_branch: "main".to_string(),
            branch_name: "mine".to_string(),
            initial_branch: "mine".to_string(),
            worktree_path: self.worktree.to_string_lossy().into_owned(),
        });
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        (engine, tmp)
    }
}

/// Process worker events until `done` holds, failing the test after 30 seconds.
fn pump_until(engine: &mut Engine, mut done: impl FnMut(&mut Engine, &WorkerEvent) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            let finished = done(engine, &event);
            let _ = engine.process_worker_event(event);
            if finished {
                return;
            }
        }
    }
    panic!("the awaited worker event never came");
}

/// Run the engine's own probe of agent `x1`'s folder and apply its verdict.
fn probe(engine: &mut Engine) -> FolderRepoStatus {
    engine.spawn_folder_repo_probe("x1");
    pump_until(
        engine,
        |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, .. } if session_id == "x1"),
    );
    engine.folder_repo_status("x1")
}

/// Apply `command` and wait for the final of the status op it started.
fn final_of(engine: &mut Engine, command: WireCommand) -> String {
    let answer = engine.apply_wire(command);
    assert!(answer.is_ok(), "{answer:?}");
    let mut said = String::new();
    pump_until(engine, |_, event| match event {
        WorkerEvent::StatusOpCompleted { resolved } => {
            said = format!("{resolved:?}");
            true
        }
        _ => false,
    });
    said
}

fn branch_sync_enrols(engine: &Engine) -> bool {
    engine.update_branch_sync_sessions();
    engine
        .branch_sync_sessions
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.session_id == "x1")
}

fn pr_sync_discovers(engine: &Engine) -> Option<String> {
    engine.write_pr_sync_plan();
    engine
        .pr_sync_sessions
        .lock()
        .unwrap()
        .iter()
        .find(|entry| entry.session_id == "x1")
        .and_then(|entry| entry.discovery.as_ref())
        .map(|discovery| discovery.worktree_path.clone())
}

/// A worktree of the project's repository answers the probe as a working
/// repository, so the Changes pane, the branch features, branch sync and
/// pull-request detection all take it.
#[test]
fn a_persons_worktree_of_the_project_has_the_branch_features() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();

    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    let access = engine.session_git_access("x1").unwrap();
    assert!(access.changes_panel_works(), "{access:?}");
    assert!(access.mutations_allowed(), "{access:?}");
    assert_eq!(access.quiet_reason(), None);
    let worktree = engine
        .branch_git_workspace("x1", "push", STANDALONE_ADD_AS_PROJECT_REMEDY)
        .map(|worktree| worktree.worktree_path.to_string());
    assert_eq!(
        worktree.ok().as_deref(),
        Some(persons.worktree.to_str().unwrap())
    );
    assert!(branch_sync_enrols(&engine));
    assert_eq!(
        pr_sync_discovers(&engine).as_deref(),
        Some(persons.worktree.to_str().unwrap())
    );
    let session = engine.session_by_id("x1").unwrap().clone();
    assert!(matches!(
        engine.session_env_overlay(&session),
        crate::engine::EnvOverlay::Project { .. }
    ));
}

/// One way the person's worktree stops being the project's: its name, what is
/// done to the folder, the probe's verdict, and words its sentences carry.
type BadFolder = (&'static str, fn(&Path), FolderRepoStatus, &'static str);

/// The folder gone, a plain folder in its place, or another repository in
/// its place: the Changes pane is quiet with this kind's own sentence, the
/// branch features refuse with one, nothing calls it a missing working copy
/// or offers to recreate it, and no background sync runs git there.
#[test]
fn a_persons_worktree_that_is_gone_or_not_the_projects_is_left_alone() {
    let cases: [BadFolder; 3] = [
        (
            "gone",
            |worktree| std::fs::remove_dir_all(worktree).unwrap(),
            FolderRepoStatus::Missing,
            "no longer exists",
        ),
        (
            "a plain folder",
            |worktree| {
                std::fs::remove_dir_all(worktree).unwrap();
                std::fs::create_dir_all(worktree).unwrap();
                std::fs::write(worktree.join("plain.txt"), "plain\n").unwrap();
            },
            FolderRepoStatus::NoRepo,
            "no longer a git worktree",
        ),
        (
            "another repository",
            |worktree| {
                std::fs::remove_dir_all(worktree).unwrap();
                std::fs::create_dir_all(worktree).unwrap();
                git(worktree, &["init", "-q", "-b", "mine"]);
                git(
                    worktree,
                    &[
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@t",
                        "commit",
                        "-q",
                        "--allow-empty",
                        "-m",
                        "other",
                    ],
                );
            },
            FolderRepoStatus::InsideRepoRootedElsewhere,
            "no longer a worktree of",
        ),
    ];
    for (case, make, expected, says) in cases {
        let persons = Persons::new();
        let (mut engine, _tmp) = persons.engine();
        assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo, "{case}");
        make(&persons.worktree);

        assert_eq!(probe(&mut engine), expected, "{case}");
        let access = engine.session_git_access("x1").unwrap();
        assert!(!access.changes_panel_works(), "{case}: {access:?}");
        assert!(!access.mutations_allowed(), "{case}: {access:?}");
        assert!(!access.working_copy_missing(), "{case}: {access:?}");
        let quiet = access.quiet_reason().unwrap_or_default();
        assert!(quiet.contains(says), "{case}: {quiet}");
        assert!(!quiet.contains("working copy"), "{case}: {quiet}");
        assert!(!engine.working_copy_missing("x1"), "{case}");
        assert!(
            engine.recreate_working_copy_inputs("x1").is_none(),
            "{case}"
        );

        let refused = engine
            .branch_git_workspace("x1", "push", STANDALONE_ADD_AS_PROJECT_REMEDY)
            .map(|worktree| worktree.worktree_path.to_string())
            .expect_err(case);
        let refused = format!("{refused:#}");
        assert!(refused.contains(says), "{case}: {refused}");
        assert!(!refused.contains("standalone"), "{case}: {refused}");
        assert!(!refused.contains("working copy"), "{case}: {refused}");

        assert!(
            !branch_sync_enrols(&engine),
            "{case}: branch sync enrolled it"
        );
        assert_eq!(
            pr_sync_discovers(&engine),
            None,
            "{case}: pull-request sync"
        );
    }
}

/// The browser's own look at the folder may record what it found; a look
/// that only says the folder is a repository's top level cannot say whose,
/// so it hands the question to the engine's own probe.
#[test]
fn the_browsers_look_records_a_persons_worktree_status() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);

    assert!(engine.record_folder_repo_status("x1", FolderRepoStatus::NoRepo));
    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::NoRepo);

    assert!(!engine.record_folder_repo_status("x1", FolderRepoStatus::WorkingRepo));
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, .. } if session_id == "x1"),
    );
    assert_eq!(
        engine.folder_repo_status("x1"),
        FolderRepoStatus::WorkingRepo
    );
}

/// A push refuses, and pushes nothing, when the person's branch tracks
/// something other than origin's branch of its own name.
#[test]
fn push_keeps_an_upstream_the_person_chose() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    git(&persons.worktree, &["fetch", "-q", "origin"]);
    git(
        &persons.worktree,
        &["branch", "--set-upstream-to=origin/main"],
    );
    git(
        &persons.worktree,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "work",
        ],
    );

    let said = final_of(
        &mut engine,
        WireCommand::Push {
            session_id: "x1".to_string(),
        },
    );

    assert!(said.contains("origin/main"), "{said}");
    assert!(said.contains("nothing was pushed"), "{said}");
    assert_eq!(
        git_or_empty(
            &persons.origin,
            &["rev-parse", "--verify", "--quiet", "refs/heads/mine"]
        ),
        ""
    );
    assert_eq!(
        git(&persons.worktree, &["config", "--get", "branch.mine.merge"]),
        "refs/heads/main"
    );
}

/// With no upstream, the push publishes the branch to origin and sets
/// origin's branch of the same name as its upstream.
#[test]
fn push_publishes_a_persons_branch_with_no_upstream() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);

    let said = final_of(
        &mut engine,
        WireCommand::Push {
            session_id: "x1".to_string(),
        },
    );

    assert!(said.contains("Pushed"), "{said}");
    assert_eq!(
        git(
            &persons.origin,
            &["rev-parse", "--verify", "refs/heads/mine"]
        ),
        git(&persons.worktree, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(&persons.worktree, &["config", "--get", "branch.mine.merge"]),
        "refs/heads/mine"
    );
}

/// A pull fast-forwards the person's branch to origin's.
#[test]
fn pull_fast_forwards_a_persons_worktree() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    git(
        &persons.repo,
        &["commit", "-q", "--allow-empty", "-m", "on origin"],
    );
    git(&persons.repo, &["push", "-q", "origin", "main:mine"]);
    let origins = git(&persons.origin, &["rev-parse", "refs/heads/mine"]);

    let answer = engine.apply_wire(WireCommand::Pull {
        session_id: "x1".to_string(),
    });
    assert!(answer.is_ok(), "{answer:?}");
    pump_until(&mut engine, |_, event| {
        matches!(event, WorkerEvent::PullCompleted { .. })
    });

    assert_eq!(git(&persons.worktree, &["rev-parse", "HEAD"]), origins);
}

/// A branch switched in the worktree outside dux becomes the agent's branch,
/// its name and its saved record, as for an agent dux made.
#[test]
fn branch_sync_follows_a_branch_switched_outside_dux() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    git(&persons.worktree, &["switch", "-q", "-c", "switched"]);
    assert!(branch_sync_enrols(&engine));
    let entry = engine
        .branch_sync_sessions
        .lock()
        .unwrap()
        .iter()
        .find(|entry| entry.session_id == "x1")
        .cloned()
        .unwrap();
    let actual = crate::git::current_branch_opt(&persons.worktree)
        .unwrap()
        .unwrap();

    let update = super::branch_sync_update(
        &entry,
        &actual,
        &mut std::collections::HashMap::new(),
        &mut std::collections::HashSet::new(),
        &std::sync::Mutex::new(std::collections::HashSet::new()),
        &mut super::BranchSyncFailures::default(),
    )
    .expect("the pass saw the switch");
    engine.process_worker_event(WorkerEvent::BranchSyncReady(vec![update]));

    let session = engine.session_by_id("x1").unwrap();
    assert_eq!(session.branch_name(), Some("switched"));
    assert_eq!(session.display_label(), "switched");
    let stored = engine.session_store.load_sessions().unwrap();
    let stored = stored.iter().find(|s| s.id == "x1").unwrap();
    assert_eq!(stored.branch_name(), Some("switched"));
}

/// Staging one file stages that file alone, and discarding another restores
/// that file alone.
#[test]
fn stage_and_discard_touch_only_the_file_asked_for() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    std::fs::write(persons.worktree.join("a.txt"), "a changed\n").unwrap();
    std::fs::write(persons.worktree.join("b.txt"), "b changed\n").unwrap();
    std::fs::write(persons.worktree.join("c.txt"), "untracked\n").unwrap();
    let status = |worktree: &Path| git(worktree, &["status", "--porcelain=v1"]);

    engine
        .apply_wire(WireCommand::StageFile {
            session_id: "x1".to_string(),
            path: "a.txt".to_string(),
        })
        .unwrap();
    let worktree = persons.worktree.clone();
    pump_until(&mut engine, |_, _| status(&worktree).contains("M  a.txt"));
    assert_eq!(status(&persons.worktree), "M  a.txt\n M b.txt\n?? c.txt");

    engine
        .apply_wire(WireCommand::DiscardFile {
            session_id: "x1".to_string(),
            path: "b.txt".to_string(),
        })
        .unwrap();
    pump_until(&mut engine, |_, _| !status(&worktree).contains("b.txt"));
    assert_eq!(status(&persons.worktree), "M  a.txt\n?? c.txt");
    assert_eq!(
        std::fs::read_to_string(persons.worktree.join("a.txt")).unwrap(),
        "a changed\n"
    );
    assert_eq!(
        std::fs::read_to_string(persons.worktree.join("b.txt")).unwrap(),
        "b\n"
    );
}

/// The project's startup command runs again in the person's worktree on
/// request, with the project's environment.
#[test]
fn the_startup_command_reruns_in_a_persons_worktree_with_the_projects_environment() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    let project = &mut engine.projects[0];
    project.startup_command = Some("printf '%s' \"$PROJECT_ONLY\" > rerun.txt".to_string());
    project
        .env
        .insert("PROJECT_ONLY".to_string(), "from the project".to_string());

    let said = final_of(
        &mut engine,
        WireCommand::RerunStartupCommand {
            session_id: "x1".to_string(),
        },
    );

    assert_eq!(
        std::fs::read_to_string(persons.worktree.join("rerun.txt")).ok(),
        Some("from the project".to_string()),
        "{said}"
    );
}
