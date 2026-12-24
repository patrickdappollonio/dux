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
    _root: crate::test_scratch::ScratchDir,
    repo: PathBuf,
    origin: PathBuf,
    worktree: PathBuf,
}

impl Persons {
    fn new() -> Self {
        let root = crate::test_scratch::ScratchDir::new();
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

/// Run the engine's own probe of agent `x1`'s folder and apply its verdict,
/// waiting for the probe's own answer, not another look's.
fn probe(engine: &mut Engine) -> FolderRepoStatus {
    engine.spawn_folder_repo_probe("x1");
    let probing = crate::engine::InFlightKey::FolderRepoProbe("x1".to_string());
    let deadline = Instant::now() + Duration::from_secs(30);
    while engine.is_in_flight(&probing) {
        assert!(Instant::now() < deadline, "the probe never answered");
        if let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) {
            let _ = engine.process_worker_event(event);
        }
    }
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

fn branch_sync_enrols(engine: &mut Engine) -> bool {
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
    assert!(branch_sync_enrols(&mut engine));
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
/// its place, once probed: the Changes pane is quiet with this kind's own
/// sentence, the branch features refuse with one, nothing calls it a missing
/// working copy or offers to recreate it, and neither branch sync nor
/// pull-request discovery plans to read it. What happens before a new probe
/// is the swapped-folder test's.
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
            !branch_sync_enrols(&mut engine),
            "{case}: branch sync enrolled it"
        );
        assert_eq!(
            pr_sync_discovers(&engine),
            None,
            "{case}: pull-request sync"
        );
    }
}

/// A verdict another look reports while the engine's probe runs does not
/// end the probe: whoever waits for the fresh look asked for gets the probe's
/// answer, not the answer of a look that began before it was asked for.
#[test]
fn another_looks_verdict_does_not_end_the_probe() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::CheckoutRepositoryRead { session_id, .. } if session_id == "x1"),
    );
    std::fs::remove_dir_all(&persons.worktree).unwrap();
    std::fs::create_dir_all(&persons.worktree).unwrap();
    let session = engine.session_by_id("x1").unwrap().clone();
    assert!(engine.folder_check(&session).confirm("push").is_err());

    engine.spawn_folder_repo_probe("x1");
    let reported = engine
        .worker_rx
        .recv_timeout(Duration::from_secs(30))
        .unwrap();
    assert!(
        matches!(reported, WorkerEvent::FolderRepoStatusReady { .. }),
        "{reported:?}"
    );
    engine.process_worker_event(reported);

    assert!(
        engine.is_in_flight(&crate::engine::InFlightKey::FolderRepoProbe(
            "x1".to_string()
        ))
    );
}

/// A verdict from a look that began before the one behind the verdict held,
/// arriving after it, is dropped: the folder is never judged by the older look.
#[test]
fn a_late_verdict_from_an_older_look_is_dropped() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    let older = Instant::now();
    let newer = older + Duration::from_millis(1);

    for (status, looked) in [
        (FolderRepoStatus::NoRepo, newer),
        (FolderRepoStatus::WorkingRepo, older),
    ] {
        engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
            session_id: "x1".to_string(),
            status,
            looked,
            probe: None,
        });
    }

    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::NoRepo);
}

/// A verdict the browser's own look records is ordered by when that look
/// began, as every other look's is: an older look never replaces the verdict
/// of a newer one, whichever records it.
#[test]
fn a_verdict_the_browser_records_is_ordered_by_when_its_look_began() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    let oldest = Instant::now();
    let older = oldest + Duration::from_millis(1);
    let newer = older + Duration::from_millis(1);
    engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
        session_id: "x1".to_string(),
        status: FolderRepoStatus::NoRepo,
        looked: older,
        probe: None,
    });

    assert!(!engine.record_folder_repo_status("x1", FolderRepoStatus::Missing, oldest));
    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::NoRepo);

    assert!(engine.record_folder_repo_status("x1", FolderRepoStatus::Missing, newer));
    engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
        session_id: "x1".to_string(),
        status: FolderRepoStatus::NoRepo,
        looked: older,
        probe: None,
    });
    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::Missing);

    let mut managed = crate::engine::test_support::sample_session("s1", "p1", "feature");
    if let AgentWorkspace::Managed(copy) = &mut managed.workspace {
        copy.worktree_path = persons.repo.to_string_lossy().into_owned();
    }
    engine.sessions.push(managed);
    assert!(engine.record_managed_worktree_status("s1", FolderRepoStatus::Missing, newer));
    assert!(!engine.record_managed_worktree_status("s1", FolderRepoStatus::WorkingRepo, older));
    assert_eq!(engine.folder_repo_status("s1"), FolderRepoStatus::Missing);
}

/// git's confirmation that the folder is the project's worktree is a look of
/// its own: a probe that began before it cannot put back that the folder is
/// not a worktree.
#[test]
fn a_confirmation_outranks_a_look_that_began_before_it() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    let before = Instant::now();
    engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
        session_id: "x1".to_string(),
        status: FolderRepoStatus::NoRepo,
        looked: before,
        probe: None,
    });
    let session = engine.session_by_id("x1").unwrap().clone();
    let between = Instant::now();

    engine
        .folder_check(&session)
        .confirm("push")
        .expect("the worktree is the project's");
    while let Ok(event) = engine.worker_rx.try_recv() {
        engine.process_worker_event(event);
    }
    engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
        session_id: "x1".to_string(),
        status: FolderRepoStatus::NoRepo,
        looked: between,
        probe: None,
    });

    assert_eq!(
        engine.folder_repo_status("x1"),
        FolderRepoStatus::WorkingRepo
    );
}

/// The probe's finding is ordered by when its own look at the folder began,
/// not by when it was asked for: a confirmation that began and ended while
/// the probe waited for the folder cannot hide that the folder is gone since.
#[test]
fn a_probe_that_waited_for_the_folder_is_not_outranked_by_an_earlier_confirmation() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::CheckoutRepositoryRead { session_id, .. } if session_id == "x1"),
    );
    let session = engine.session_by_id("x1").unwrap().clone();

    let silenced = crate::folder_wait::silence(&persons.worktree);
    engine.spawn_folder_repo_probe("x1");
    engine
        .folder_check(&session)
        .confirm("push")
        .expect("the worktree is the project's");
    std::fs::remove_dir_all(&persons.worktree).unwrap();
    drop(silenced);
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, probe: Some(_), .. } if session_id == "x1"),
    );

    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::Missing);
}

/// A verdict that arrives after its agent was deleted is dropped and leaves
/// nothing behind about the folder.
#[test]
fn a_late_verdict_for_a_deleted_agent_leaves_nothing_behind() {
    let (mut engine, _tmp) = test_engine();

    engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
        session_id: "deleted".to_string(),
        status: FolderRepoStatus::NoRepo,
        looked: Instant::now(),
        probe: None,
    });

    assert!(!engine.folder_looks.knows("deleted"));
}

/// A probe asked for while one runs is followed by another once that one
/// answers, so the ask is answered by a look that began after it.
#[test]
fn a_probe_asked_for_while_one_runs_is_followed_by_another() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    engine.spawn_folder_repo_probe("x1");
    engine.spawn_folder_repo_probe("x1");

    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, probe: Some(_), .. } if session_id == "x1"),
    );

    assert!(
        engine.is_in_flight(&crate::engine::InFlightKey::FolderRepoProbe(
            "x1".to_string()
        ))
    );
}

/// The browser's own look at the folder may record what it found; a look
/// that only says the folder is a repository's top level cannot say whose,
/// so it hands the question to the engine's own probe.
#[test]
fn the_browsers_look_records_a_persons_worktree_status() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);

    assert!(engine.record_folder_repo_status(
        "x1",
        FolderRepoStatus::NoRepo,
        std::time::Instant::now()
    ));
    assert_eq!(engine.folder_repo_status("x1"), FolderRepoStatus::NoRepo);

    assert!(!engine.record_folder_repo_status(
        "x1",
        FolderRepoStatus::WorkingRepo,
        std::time::Instant::now()
    ));
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, probe: Some(_), .. } if session_id == "x1"),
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

/// With no upstream, the push publishes the branch to origin's branch of the
/// same name and writes no upstream into the person's configuration.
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
        git_or_empty(&persons.worktree, &["config", "--get", "branch.mine.merge"]),
        ""
    );
    assert_eq!(
        git_or_empty(
            &persons.worktree,
            &["config", "--get", "branch.mine.remote"]
        ),
        ""
    );
}

/// A pull fast-forwards the person's branch to origin's branch it tracks.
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
    git(&persons.worktree, &["fetch", "-q", "origin"]);
    git(
        &persons.worktree,
        &["branch", "--set-upstream-to=origin/mine"],
    );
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
    assert!(branch_sync_enrols(&mut engine));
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

/// Staging one file stages that file alone, discarding another restores that
/// file alone, and discarding a file git does not track deletes it alone.
#[test]
fn stage_and_discard_touch_only_the_file_asked_for() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    std::fs::write(persons.worktree.join("a.txt"), "a changed\n").unwrap();
    std::fs::write(persons.worktree.join("b.txt"), "b changed\n").unwrap();
    std::fs::write(persons.worktree.join("c.txt"), "untracked\n").unwrap();
    // Without the index lock git status takes to refresh the index, which
    // would make the stage it waits on fail.
    let status = |worktree: &Path| {
        git(
            worktree,
            &["--no-optional-locks", "status", "--porcelain=v1"],
        )
    };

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

    // A file git does not track is deleted, and nothing else.
    std::fs::write(persons.worktree.join("d.txt"), "also untracked\n").unwrap();
    engine
        .apply_wire(WireCommand::DiscardFile {
            session_id: "x1".to_string(),
            path: "c.txt".to_string(),
        })
        .unwrap();
    pump_until(&mut engine, |_, _| !persons.worktree.join("c.txt").exists());
    assert_eq!(status(&persons.worktree), "M  a.txt\n?? d.txt");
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

/// A rerun git refuses, because a plain folder is in the worktree's place
/// since the last look, says why with the folder's sentence and sends nobody
/// to a log no run wrote.
#[test]
fn a_refused_startup_rerun_points_at_no_log() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    engine.projects[0].startup_command = Some("true".to_string());
    std::fs::remove_dir_all(&persons.worktree).unwrap();
    std::fs::create_dir_all(&persons.worktree).unwrap();

    let said = final_of(
        &mut engine,
        WireCommand::RerunStartupCommand {
            session_id: "x1".to_string(),
        },
    );

    assert!(said.contains("no longer a git worktree"), "{said}");
    assert!(!said.contains("logs"), "{said}");
}

/// A rerun that ran but whose log could not be kept, here because its log
/// folder was gone by the time the log was written, says so and sends nobody
/// to the logs.
#[test]
fn a_startup_rerun_that_kept_no_log_points_at_none() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    engine.projects[0].startup_command =
        Some("rm -rf \"$(dirname \"$DUX_STARTUP_COMMAND_LOG\")\"; exit 7".to_string());

    let said = final_of(
        &mut engine,
        WireCommand::RerunStartupCommand {
            session_id: "x1".to_string(),
        },
    );

    assert!(said.contains("its log was not kept"), "{said}");
    assert!(!said.contains("Open the startup command logs"), "{said}");
}

/// A project whose person's worktree lives inside the main checkout, at
/// `.worktrees/mine`, the way many people keep them; the main checkout on
/// `main` tracking origin's, with work staged, a change not staged, a file
/// git does not track, and a commit not pushed.
fn nested() -> Persons {
    let root = crate::test_scratch::ScratchDir::new();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "user.email", "t@t"]);
    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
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
    git(&repo, &["push", "-q", "-u", "origin", "main"]);
    let worktree = repo.join(".worktrees").join("mine");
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
    git(
        &repo,
        &["commit", "-q", "--allow-empty", "-m", "not pushed"],
    );
    std::fs::write(repo.join("a.txt"), "a staged\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    std::fs::write(repo.join("a.txt"), "a staged, then changed\n").unwrap();
    std::fs::write(repo.join("notes.txt"), "the person's notes\n").unwrap();
    Persons {
        _root: root,
        repo,
        origin,
        worktree,
    }
}

/// Everything in the main checkout and its origin a write or a branch read
/// in the wrong repository would change, and the agent's name.
fn untouched(persons: &Persons, engine: &Engine) -> Vec<String> {
    let repo = &persons.repo;
    let plain = std::fs::read_dir(&persons.worktree).map_or_else(
        |_| Vec::new(),
        |entries| {
            let mut names: Vec<String> = entries
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        },
    );
    let session = engine.session_by_id("x1").unwrap();
    vec![
        git(repo, &["rev-parse", "HEAD"]),
        git(repo, &["symbolic-ref", "HEAD"]),
        git(repo, &["ls-files", "--stage"]),
        git(repo, &["status", "--porcelain=v1", "--untracked-files=all"]),
        git(repo, &["for-each-ref"]),
        git(repo, &["config", "--local", "--list"]),
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        std::fs::read_to_string(persons.worktree.join("kept.txt")).unwrap_or_default(),
        repo.join(".git").join("FETCH_HEAD").exists().to_string(),
        git(&persons.origin, &["for-each-ref"]),
        plain.join(","),
        session.branch_name().unwrap_or_default().to_string(),
        session.display_label(),
    ]
}

/// What the swapped-folder test does after the swap, by name: every write
/// dux runs in the folder, and branch sync's read of its branch.
type SwapAction = (&'static str, fn(&mut Engine) -> String);

fn swap_actions() -> [SwapAction; 7] {
    [
        ("push", |engine| {
            final_of(
                engine,
                WireCommand::Push {
                    session_id: "x1".to_string(),
                },
            )
        }),
        ("pull", |engine| {
            let answer = engine.apply_wire(WireCommand::Pull {
                session_id: "x1".to_string(),
            });
            assert!(answer.is_ok(), "{answer:?}");
            let mut said = String::new();
            pump_until(engine, |_, event| match event {
                WorkerEvent::PullCompleted { status, .. } => {
                    said = format!("{status:?}");
                    true
                }
                _ => false,
            });
            said
        }),
        ("commit", |engine| {
            final_of(
                engine,
                WireCommand::CommitChanges {
                    session_id: "x1".to_string(),
                    message: "into the wrong repository".to_string(),
                },
            )
        }),
        ("stage", |engine| {
            final_of(
                engine,
                WireCommand::StageFile {
                    session_id: "x1".to_string(),
                    path: "plain.txt".to_string(),
                },
            )
        }),
        ("unstage", |engine| {
            final_of(
                engine,
                WireCommand::UnstageFile {
                    session_id: "x1".to_string(),
                    path: "kept.txt".to_string(),
                },
            )
        }),
        ("discard", |engine| {
            final_of(
                engine,
                WireCommand::DiscardFile {
                    session_id: "x1".to_string(),
                    path: "notes.txt".to_string(),
                },
            )
        }),
        ("branch sync", |engine| {
            assert!(branch_sync_enrols(engine));
            let entry = engine
                .branch_sync_sessions
                .lock()
                .unwrap()
                .iter()
                .find(|entry| entry.session_id == "x1")
                .cloned()
                .unwrap();
            let tx = engine.worker_tx.clone();
            let read = super::branch_sync_read(
                &entry,
                &tx,
                &mut crate::poller_status::FailureStreaks::default(),
                &mut std::collections::HashSet::new(),
                &mut super::BranchSyncFailures::default(),
            );
            if let Some(actual) = read {
                let update = super::branch_sync_update(
                    &entry,
                    &actual,
                    &mut std::collections::HashMap::new(),
                    &mut std::collections::HashSet::new(),
                    &std::sync::Mutex::new(std::collections::HashSet::new()),
                    &mut super::BranchSyncFailures::default(),
                );
                engine.process_worker_event(WorkerEvent::BranchSyncReady(
                    update.into_iter().collect(),
                ));
                return format!("read {actual}");
            }
            "no further look at the folder was made".to_string()
        }),
    ]
}

/// The person removes their worktree with git and a plain folder takes its
/// place inside the main checkout, which has staged a file in it; git, asked
/// there, answers for the main checkout. With no new look at the folder between, every write and
/// the branch read refuse in this kind's own words, the main checkout, its
/// index, its branch, its remote and the agent's name stay as they were, and
/// the stale verdict is corrected.
#[test]
fn a_persons_worktree_swapped_for_a_plain_folder_inside_the_checkout_is_never_written() {
    for (action, act) in swap_actions() {
        let persons = nested();
        let (mut engine, _tmp) = persons.engine();
        assert_eq!(
            probe(&mut engine),
            FolderRepoStatus::WorkingRepo,
            "{action}"
        );
        git(
            &persons.repo,
            &["worktree", "remove", persons.worktree.to_str().unwrap()],
        );
        std::fs::create_dir_all(&persons.worktree).unwrap();
        std::fs::write(persons.worktree.join("plain.txt"), "plain\n").unwrap();
        std::fs::write(persons.worktree.join("notes.txt"), "more notes\n").unwrap();
        // Something the main checkout staged inside that folder, as git sees it there.
        std::fs::write(persons.worktree.join("kept.txt"), "kept\n").unwrap();
        git(&persons.repo, &["add", ".worktrees/mine/kept.txt"]);
        std::fs::write(persons.worktree.join("kept.txt"), "kept, changed since\n").unwrap();
        let before = untouched(&persons, &engine);

        let said = act(&mut engine);

        assert_eq!(untouched(&persons, &engine), before, "{action}: {said}");
        if action != "branch sync" {
            assert!(said.contains("no longer a worktree of"), "{action}: {said}");
        }
        if engine.folder_repo_status("x1") == FolderRepoStatus::WorkingRepo {
            pump_until(
                &mut engine,
                |_, event| matches!(event, WorkerEvent::FolderRepoStatusReady { session_id, status, .. } if session_id == "x1" && *status != FolderRepoStatus::WorkingRepo),
            );
        }
        assert_eq!(
            engine.folder_repo_status("x1"),
            FolderRepoStatus::InsideRepoRootedElsewhere,
            "{action}: the verdict"
        );
    }
}

/// `nested()`'s worktree removed with git and a plain folder put in its place,
/// inside the main checkout, with no look at it since.
fn swap_for_a_plain_folder(persons: &Persons) {
    git(
        &persons.repo,
        &["worktree", "remove", persons.worktree.to_str().unwrap()],
    );
    std::fs::create_dir_all(&persons.worktree).unwrap();
    std::fs::write(persons.worktree.join("plain.txt"), "plain\n").unwrap();
}

/// A fork of an agent whose worktree a plain folder inside the main checkout
/// replaced reads nothing there: git confirms the folder first, the fork
/// fails in the folder's own words, and no worktree is made from the main
/// checkout's commit.
#[test]
fn a_fork_of_an_agent_whose_worktree_was_replaced_reads_nothing_there() {
    let persons = nested();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    swap_for_a_plain_folder(&persons);
    let worktrees_before = git(&persons.repo, &["worktree", "list", "--porcelain"]);

    let answer = engine.apply_wire(WireCommand::ForkSession {
        session_id: "x1".to_string(),
        name: "forked".to_string(),
    });
    assert!(answer.is_ok(), "{answer:?}");
    let mut said = String::new();
    pump_until(&mut engine, |_, event| match event {
        WorkerEvent::CreateAgentFailed { message, .. } => {
            said = message.message().to_string();
            true
        }
        WorkerEvent::AgentLaunchReady(_) => panic!("the fork went ahead"),
        _ => false,
    });

    assert!(said.contains("no longer a worktree of"), "{said}");
    assert_eq!(
        git(&persons.repo, &["worktree", "list", "--porcelain"]),
        worktrees_before
    );
    assert!(!git_or_empty(&persons.repo, &["branch", "--list", "forked"]).contains("forked"));
}

/// A launch of an agent in the person's worktree, a reconnect or a reopen at
/// startup alike, gives it the project's variables only once git confirms,
/// in the launch's own work, that its folder is the project's worktree: with
/// a plain folder in its place, the agent starts with the global variables
/// alone and the person is told why, though the last look said the folder
/// was the worktree.
#[test]
fn a_launch_gives_the_projects_variables_only_once_git_confirms_the_folder() {
    for (swapped, kind) in [
        (
            false,
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: "reconnected".into(),
            },
        ),
        (
            true,
            crate::worker::AgentLaunchKind::Reconnect {
                status_message: "reconnected".into(),
            },
        ),
        (true, crate::worker::AgentLaunchKind::StartupAutoReopen),
    ] {
        let persons = nested();
        let (mut engine, _tmp) = persons.engine();
        crate::test_provider::defuse_config(&mut engine.config);
        engine.projects[0]
            .env
            .insert("PROJECT_ONLY".to_string(), "a secret".to_string());
        assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
        if swapped {
            swap_for_a_plain_folder(&persons);
        }
        let session = engine.session_by_id("x1").unwrap().clone();
        let request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            kind,
        );
        let has_secret =
            |env: &[(String, String)]| env.iter().any(|(name, _)| name == "PROJECT_ONLY");
        assert!(!has_secret(&request.env), "nothing before git confirms");

        let (env, said) = launched(&mut engine, request);
        let env = env.unwrap_or_else(|failed| panic!("{failed}"));

        assert_eq!(has_secret(&env), !swapped, "swapped: {swapped}");
        assert_eq!(
            said.contains("started with the global environment variables only"),
            swapped,
            "{said}"
        );
        if swapped {
            assert!(said.contains("no longer a worktree of"), "{said}");
        }
    }
}

/// Run the launch `request` to its end, handing a launch that started to the
/// engine: the environment its agent started with, or the sentence it failed
/// with, and everything posted meanwhile.
fn launched(
    engine: &mut Engine,
    request: crate::worker::AgentLaunchRequest,
) -> (Result<Vec<(String, String)>, String>, String) {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::agent_job::run_agent_launch_job(request, &tx, &engine.spawn_gate());
    let mut told = Vec::new();
    let mut ended = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            WorkerEvent::AgentLaunchReady(ready) => {
                ended = Some(Ok(ready.request.env.clone()));
                engine.process_worker_event(WorkerEvent::AgentLaunchReady(ready));
                told.extend(posted(engine));
            }
            WorkerEvent::AgentLaunchFailed(failed) => {
                ended = Some(Err(failed.message.message().to_string()));
            }
            WorkerEvent::PollerStatus(status) => told.push(status.message),
            _ => {}
        }
    }
    (ended.expect("a launch answer"), told.join(" "))
}

/// A launch the engine does not keep, here because its agent was deleted
/// while it ran, is never said to have started, though git did not confirm
/// the folder.
#[test]
fn a_launch_the_engine_drops_is_never_said_to_have_started() {
    let persons = nested();
    let (mut engine, _tmp) = persons.engine();
    crate::test_provider::defuse_config(&mut engine.config);
    engine.projects[0]
        .env
        .insert("PROJECT_ONLY".to_string(), "a secret".to_string());
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    swap_for_a_plain_folder(&persons);
    let session = engine.session_by_id("x1").unwrap().clone();
    let request = engine.build_agent_launch_request(
        session,
        crate::model::ConversationStart::Fresh,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    engine.sessions.retain(|session| session.id != "x1");

    let (ended, said) = launched(&mut engine, request);

    assert!(ended.is_ok(), "{ended:?}");
    assert!(!said.contains("started with"), "{said}");
}

/// A launch that fails after git did not confirm the folder, here because
/// its provider's command is not there, is never said to have started.
#[test]
fn a_launch_that_fails_is_never_said_to_have_started() {
    let persons = nested();
    let (mut engine, _tmp) = persons.engine();
    crate::test_provider::defuse_config(&mut engine.config);
    engine.projects[0]
        .env
        .insert("PROJECT_ONLY".to_string(), "a secret".to_string());
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    swap_for_a_plain_folder(&persons);
    let session = engine.session_by_id("x1").unwrap().clone();
    let mut request = engine.build_agent_launch_request(
        session,
        crate::model::ConversationStart::Fresh,
        (24, 80),
        crate::worker::AgentLaunchKind::StartupAutoReopen,
    );
    request.provider_config.command = "dux-test-no-such-provider".to_string();

    let (ended, said) = launched(&mut engine, request);

    assert!(ended.is_err(), "the agent started");
    assert!(!said.contains("started with"), "{said}");
}

/// A project variable that cannot be resolved stops only a launch that would
/// give it to the agent: once git confirms the folder the start is refused
/// and the variable named; with a plain folder in the worktree's place the
/// agent starts with the global variables, never with none, and the person
/// is told why.
#[test]
fn a_broken_project_variable_stops_only_a_launch_that_would_get_it() {
    for swapped in [false, true] {
        let persons = nested();
        let (mut engine, _tmp) = persons.engine();
        crate::test_provider::defuse_config(&mut engine.config);
        engine.projects[0]
            .env
            .insert("BROKEN_ONE".to_string(), "${".to_string());
        engine
            .config
            .env
            .insert("GLOBAL_ONE".to_string(), "global".to_string());
        assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
        if swapped {
            swap_for_a_plain_folder(&persons);
        }
        let session = engine.session_by_id("x1").unwrap().clone();
        assert!(
            engine.launch_env_refusal(&session).is_none(),
            "refused before git was asked"
        );
        let request = engine.build_agent_launch_request(
            session,
            crate::model::ConversationStart::Fresh,
            (24, 80),
            crate::worker::AgentLaunchKind::StartupAutoReopen,
        );

        let (ended, said) = launched(&mut engine, request);

        if swapped {
            let env = ended.expect("the agent starts with the global variables");
            assert!(
                env.iter()
                    .any(|(name, value)| name == "GLOBAL_ONE" && value == "global"),
                "{env:?}"
            );
            assert!(
                said.contains("started with the global environment variables only"),
                "{said}"
            );
        } else {
            let refused = ended.expect_err("the agent started without its project's variables");
            assert!(refused.contains("BROKEN_ONE"), "{refused}");
        }
    }
}

/// The startup command's re-run asks git about the folder in the work that
/// runs it: in a plain folder that took the worktree's place it runs nothing.
#[test]
fn the_startup_command_does_not_rerun_in_a_plain_folder_that_took_the_worktrees_place() {
    let persons = nested();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    engine.projects[0].startup_command = Some("printf ran > rerun.txt".to_string());
    swap_for_a_plain_folder(&persons);

    let said = final_of(
        &mut engine,
        WireCommand::RerunStartupCommand {
            session_id: "x1".to_string(),
        },
    );

    assert!(!persons.worktree.join("rerun.txt").exists(), "{said}");
    assert!(said.contains("no longer a worktree of"), "{said}");
}

/// A branch-sync answer read while the folder was the person's worktree is
/// not applied once the verdict says it no longer is.
#[test]
fn a_branch_sync_answer_read_before_the_verdict_changed_is_not_applied() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    git(&persons.worktree, &["switch", "-q", "-c", "switched"]);
    assert!(branch_sync_enrols(&mut engine));
    let entry = engine
        .branch_sync_sessions
        .lock()
        .unwrap()
        .iter()
        .find(|entry| entry.session_id == "x1")
        .cloned()
        .unwrap();
    let update = super::branch_sync_update(
        &entry,
        "switched",
        &mut std::collections::HashMap::new(),
        &mut std::collections::HashSet::new(),
        &std::sync::Mutex::new(std::collections::HashSet::new()),
        &mut super::BranchSyncFailures::default(),
    )
    .expect("the pass saw the switch");

    assert!(engine.record_folder_repo_status(
        "x1",
        FolderRepoStatus::NoRepo,
        std::time::Instant::now()
    ));
    engine.process_worker_event(WorkerEvent::BranchSyncReady(vec![update]));

    assert_eq!(
        engine.session_by_id("x1").unwrap().branch_name(),
        Some("mine")
    );
}

/// A pull request attached by hand is still asked about while the person's
/// worktree is gone or not the project's; only discovery by branch stops.
#[test]
fn attached_pull_requests_keep_refreshing_while_the_worktree_is_out_of_reach() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    probe(&mut engine);
    let mut attached = crate::model::AgentPr::found(
        &crate::model::PrInfo {
            number: 7,
            host: "github.com".to_string(),
            owner_repo: "acme/widgets".to_string(),
            url: "https://github.com/acme/widgets/pull/7".to_string(),
            ..Default::default()
        },
        chrono::Utc::now(),
    );
    attached.found = false;
    attached.attached = true;
    engine.agent_prs.insert("x1".to_string(), vec![attached]);
    std::fs::remove_dir_all(&persons.worktree).unwrap();
    assert_eq!(probe(&mut engine), FolderRepoStatus::Missing);

    engine.write_pr_sync_plan();
    let plan = engine.pr_sync_sessions.lock().unwrap().clone();
    let entry = plan
        .iter()
        .find(|entry| entry.session_id == "x1")
        .expect("the agent stays in the pull-request sync");
    assert!(entry.discovery.is_none());
    assert_eq!(entry.known.len(), 1);
}

/// Once the probe finds the person's worktree its project's, its origin is
/// read, so the agent list's search finds the agent by its repository.
#[test]
fn a_persons_worktree_is_found_by_its_repository_once_probed() {
    let persons = Persons::new();
    git(
        &persons.worktree,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme/widgets.git",
        ],
    );
    let (mut engine, _tmp) = persons.engine();
    engine.spawn_checkout_repository_read("x1");
    probe(&mut engine);

    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::CheckoutRepositoryRead { session_id, .. } if session_id == "x1"),
    );

    let found = engine
        .checkout_repos
        .get("x1")
        .map(|remote| format!("{remote:?}"));
    assert!(
        found
            .as_deref()
            .is_some_and(|found| found.contains("widgets")),
        "{found:?}"
    );
}

/// The project's variables are withheld from the agent's processes while its
/// folder is not the project's worktree.
#[test]
fn the_projects_environment_is_withheld_while_the_worktree_is_not_the_projects() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    let session = engine.session_by_id("x1").unwrap().clone();
    assert!(matches!(
        engine.session_env_overlay(&session),
        crate::engine::EnvOverlay::Project { .. }
    ));

    std::fs::remove_dir_all(&persons.worktree).unwrap();
    std::fs::create_dir_all(&persons.worktree).unwrap();
    assert_eq!(probe(&mut engine), FolderRepoStatus::NoRepo);

    assert!(matches!(
        engine.session_env_overlay(&session),
        crate::engine::EnvOverlay::GlobalOnly
    ));
}

/// A terminal opened for the agent gets the project's variables only once git,
/// in the terminal's own start, confirms the folder is the project's worktree:
/// with a plain folder in its place since the last look, the terminal starts
/// with the global variables alone and the person is told why.
#[test]
fn an_agent_terminal_gets_the_projects_environment_only_once_git_confirms_its_folder() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    engine.projects[0]
        .env
        .insert("PROJECT_ONLY".to_string(), "secret".to_string());
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        "echo \"project=[$PROJECT_ONLY]\"; sleep 5".to_string(),
    ];
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);

    let (confirmed, _) = engine.create_companion_terminal("x1", 24, 80).unwrap();
    let screen = terminal_text_once(&engine, &confirmed, "project=[");
    assert!(screen.contains("project=[secret]"), "{screen}");

    std::fs::remove_dir_all(&persons.worktree).unwrap();
    std::fs::create_dir_all(&persons.worktree).unwrap();
    let (replaced, _) = engine.create_companion_terminal("x1", 24, 80).unwrap();
    let screen = terminal_text_once(&engine, &replaced, "project=[");
    assert!(screen.contains("project=[]"), "{screen}");
    let mut said = Vec::new();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let WorkerEvent::PollerStatus(status) = event {
            said.push(status.message);
        }
    }
    assert!(
        said.iter()
            .any(|said| said.contains("global environment variables only")
                && said.contains("no longer a git worktree")),
        "{said:?}"
    );
}

/// The warnings and other statuses the engine has posted so far.
fn posted(engine: &Engine) -> Vec<String> {
    let mut said = Vec::new();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let WorkerEvent::PollerStatus(status) = event {
            said.push(status.message);
        }
    }
    said
}

/// A terminal dux refuses to open after git did not confirm the folder, here
/// because the folder is gone, gets the refusal alone: nothing says it opened.
#[test]
fn a_refused_terminal_is_never_said_to_have_opened() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    engine.projects[0]
        .env
        .insert("PROJECT_ONLY".to_string(), "secret".to_string());
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec!["-c".to_string(), "sleep 5".to_string()];
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    std::fs::remove_dir_all(&persons.worktree).unwrap();

    let refused = engine
        .create_companion_terminal("x1", 24, 80)
        .expect_err("a terminal opened in a folder that is gone");

    assert!(refused.to_string().contains("is gone"), "{refused}");
    let said = posted(&engine);
    assert!(
        !said.iter().any(|said| said.contains("opened with")),
        "{said:?}"
    );
}

/// A worktree on a drive that does not answer holds the terminal's start no
/// longer than the engine's thread may wait for a folder, the folder's look
/// and git's confirmation together, and git is not asked at all.
#[test]
fn a_terminal_in_a_persons_worktree_that_does_not_answer_waits_once_and_runs_no_git() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    engine.projects[0]
        .env
        .insert("PROJECT_ONLY".to_string(), "secret".to_string());
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        "echo \"project=[$PROJECT_ONLY]\"; sleep 5".to_string(),
    ];
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);
    pump_until(
        &mut engine,
        |_, event| matches!(event, WorkerEvent::CheckoutRepositoryRead { session_id, .. } if session_id == "x1"),
    );
    let hangs = crate::folder_wait::GitHangs::at(&persons.repo);
    let silenced = crate::folder_wait::silence(&persons.worktree);

    let began = Instant::now();
    let opened = {
        // As on the engine's thread, which asks no folder anything itself.
        let _engine_thread = crate::folder_wait::ask_nothing();
        engine.create_companion_terminal("x1", 24, 80)
    };
    let took = began.elapsed();
    let git_asked = hangs.git_has_it_open();
    drop(silenced);

    assert!(
        !git_asked,
        "git was asked about a folder that does not answer"
    );
    let wait = crate::folder_wait::short_wait();
    assert!(took < wait + wait / 2, "the start waited {took:?}");
    let (id, _) = opened.expect("the terminal opens with the global variables");
    let screen = terminal_text_once(&engine, &id, "project=[");
    assert!(screen.contains("project=[]"), "{screen}");
    let said = posted(&engine);
    assert!(
        said.iter()
            .any(|said| said.contains("global environment variables only")
                && said.contains("did not answer")),
        "{said:?}"
    );
}

/// A project variable that cannot be resolved stops only a terminal that
/// would get it: once git confirms the folder the terminal is refused and the
/// variable named; with a plain folder in the worktree's place the terminal
/// opens with the global variables and the person is told why.
#[test]
fn a_broken_project_variable_stops_only_a_terminal_that_would_get_it() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    engine.projects[0]
        .env
        .insert("BROKEN_ONE".to_string(), "${".to_string());
    engine
        .config
        .env
        .insert("GLOBAL_ONE".to_string(), "global".to_string());
    engine.config.terminal.command = "sh".to_string();
    engine.config.terminal.args = vec![
        "-c".to_string(),
        "echo \"global=[$GLOBAL_ONE]\"; sleep 5".to_string(),
    ];
    assert_eq!(probe(&mut engine), FolderRepoStatus::WorkingRepo);

    let refused = engine
        .create_companion_terminal("x1", 24, 80)
        .expect_err("the project's variables do not resolve");
    assert!(refused.to_string().contains("BROKEN_ONE"), "{refused}");

    std::fs::remove_dir_all(&persons.worktree).unwrap();
    std::fs::create_dir_all(&persons.worktree).unwrap();
    let (id, _) = engine
        .create_companion_terminal("x1", 24, 80)
        .expect("the terminal opens with the global variables");
    let screen = terminal_text_once(&engine, &id, "global=[");
    assert!(screen.contains("global=[global]"), "{screen}");
    let said = posted(&engine);
    assert!(
        said.iter()
            .any(|said| said.contains("global environment variables only")),
        "{said:?}"
    );
}

/// What terminal `id` shows once `needle` is on its screen, or after ten seconds.
fn terminal_text_once(engine: &Engine, id: &str, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = engine.companion_terminals[id]
            .client
            .visible_text_excerpt(usize::MAX);
        if text.contains(needle) || Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// When it is the project's own folder that is gone, the sentence says so
/// rather than asking the person to check a mount.
#[test]
fn a_project_folder_that_is_gone_is_named_as_gone() {
    let persons = Persons::new();
    let (mut engine, _tmp) = persons.engine();
    let moved = persons.repo.with_file_name("moved-away");
    engine.projects[0].path = moved.to_string_lossy().into_owned();
    if let AgentWorkspace::External(external) = &mut engine.sessions[0].workspace {
        external.project_path = Some(moved.to_string_lossy().into_owned());
    }

    assert_eq!(probe(&mut engine), FolderRepoStatus::Indeterminate);
    let refused = engine
        .branch_git_workspace("x1", "push", STANDALONE_ADD_AS_PROJECT_REMEDY)
        .map(|worktree| worktree.worktree_path.to_string())
        .expect_err("the project is gone");
    let refused = format!("{refused:#}");
    assert!(refused.contains("moved-away"), "{refused}");
    assert!(refused.contains("no longer exists"), "{refused}");
    assert!(!refused.contains("mounted"), "{refused}");
    let quiet = engine
        .session_git_access("x1")
        .unwrap()
        .quiet_reason()
        .unwrap_or_default();
    assert!(quiet.contains("moved-away"), "{quiet}");
}
