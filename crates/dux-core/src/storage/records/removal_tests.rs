//! Worktree records written by removals, with real git: an agent delete, a
//! project delete and the worktree manager say a worktree is being removed and
//! settle its record by what is left, and a folder a removal leaves behind is
//! marked until it is deleted.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::params;

use crate::engine::test_support::{
    agent_worktree, delete_through_pipeline, finish_mount_check, git, repo, sample_project,
    sample_session, test_engine,
};
use crate::engine::{Engine, WorktreeOnDelete};
use crate::storage::SessionStore;
use crate::worker::WorkerEvent;

/// The newest record at `path`: its origin, how it was recorded, its state,
/// why, and whether its folder was left behind.
#[derive(Debug, PartialEq)]
struct Record {
    origin: String,
    recorded_how: String,
    state: String,
    reason: Option<String>,
    left_behind: bool,
}

fn record_at(store: &SessionStore, path: &Path) -> Record {
    store
        .conn
        .query_row(
            "select origin, recorded_how, state, state_reason, folder_left_behind \
             from worktree_records where path = ?1 order by id desc limit 1",
            params![path.to_str().unwrap()],
            |row| {
                Ok(Record {
                    origin: row.get(0)?,
                    recorded_how: row.get(1)?,
                    state: row.get(2)?,
                    reason: row.get(3)?,
                    left_behind: row.get(4)?,
                })
            },
        )
        .unwrap()
}

/// The record at `path` once nothing is still settling it: its state is no longer removing.
fn settled_record_at(store: &SessionStore, path: &Path) -> Record {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let record = record_at(store, path);
        if record.state != "removing" || Instant::now() >= deadline {
            return record;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A record whose folder was not left behind.
fn record(origin: &str, how: &str, state: &str, reason: Option<&str>) -> Record {
    Record {
        origin: origin.to_string(),
        recorded_how: how.to_string(),
        state: state.to_string(),
        reason: reason.map(str::to_string),
        left_behind: false,
    }
}

/// What the view says of the newest record at `path` now.
fn now_at(store: &SessionStore, path: &Path) -> String {
    store
        .conn
        .query_row(
            "select now from worktree_records_now where path = ?1 order by id desc limit 1",
            params![path.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap()
}

/// An engine with project `p1` over a real repository, and its agents saved, each
/// in a worktree at the path git names it.
fn engine_with_agents(
    names: &[&str],
) -> (
    Engine,
    crate::test_scratch::ScratchDir,
    PathBuf,
    Vec<PathBuf>,
) {
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let real = tmp.path().canonicalize().unwrap();
    let worktrees = names
        .iter()
        .map(|name| agent_worktree(&mut engine, &real, &repo, name))
        .collect();
    for session in engine.sessions.clone() {
        engine.session_store.create_session(&session).unwrap();
    }
    (engine, tmp, repo, worktrees)
}

/// An agent deleted with its worktree records the worktree removed by that
/// delete; one whose worktree git refused to remove records it still there.
#[test]
fn an_agent_delete_records_its_worktree_removed_or_still_there() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["gone", "locked"]);
    git(&repo, &["worktree", "lock", worktrees[1].to_str().unwrap()]);

    delete_through_pipeline(&mut engine, "s-gone", WorktreeOnDelete::Remove, None).unwrap();
    let refused = delete_through_pipeline(&mut engine, "s-locked", WorktreeOnDelete::Remove, None);

    assert!(refused.is_err(), "git removed a locked worktree");
    assert!(!worktrees[0].exists() && worktrees[1].exists());
    let store = &engine.session_store;
    assert_eq!(
        settled_record_at(store, &worktrees[0]),
        record("created", "at_create", "removed", Some("agent_delete"))
    );
    assert_eq!(
        settled_record_at(store, &worktrees[1]),
        record("created", "at_create", "present", Some("not_removed"))
    );
    assert_eq!(store.load_pending_worktree_removals().unwrap(), Vec::new());
}

/// Every event the engine's workers send until one matches, each processed.
fn pump_until(engine: &mut Engine, mut matches: impl FnMut(&WorkerEvent) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(200)) else {
            continue;
        };
        let hit = matches(&event);
        engine.process_worker_event(event);
        if hit {
            return;
        }
    }
    panic!("the expected worker event never arrived");
}

/// A project removed keeping its worktrees leaves each worktree recorded with no
/// agent; a project deleted with its worktrees records each one removed by it.
#[test]
fn a_project_removal_keeps_its_worktrees_records_and_a_project_delete_removes_them() {
    let (mut engine, tmp, _repo, kept) = engine_with_agents(&["kept"]);
    let other = tmp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let other_repo = repo(&other);
    engine
        .projects
        .push(sample_project("p2", other_repo.to_str().unwrap()));
    let removed = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("worktrees/p2-name/removed");
    git(
        &other_repo,
        &[
            "worktree",
            "add",
            "-b",
            "removed",
            removed.to_str().unwrap(),
        ],
    );
    let mut session = sample_session("s-removed", "p2", "removed");
    if let Some(managed) = session.workspace.as_managed_mut() {
        managed.worktree_path = removed.to_string_lossy().into_owned();
    }
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);

    engine
        .apply(crate::engine::Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "p1-name".to_string(),
        })
        .unwrap();
    engine
        .apply(crate::engine::Command::DeleteProject {
            project_id: "p2".to_string(),
            project_name: "p2-name".to_string(),
        })
        .unwrap();
    finish_mount_check(&mut engine);
    pump_until(&mut engine, |event| {
        matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. })
    });

    let store = &engine.session_store;
    assert!(kept[0].exists() && !removed.exists());
    assert_eq!(now_at(store, &kept[0]), "kept_no_agent");
    assert_eq!(
        settled_record_at(store, &removed),
        record("created", "at_create", "removed", Some("project_delete"))
    );
}

/// The worktree manager records a worktree it removes as removed by it, and one
/// it removes that dux has no record of gets a record of unknown origin.
#[test]
fn the_worktree_manager_records_what_it_removes() {
    use crate::worktree_manager::{BranchRemoval, RemovalAdmission, RemovalAsked};
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["kept"]);
    engine.session_store.delete_session("s-kept").unwrap();
    engine.sessions.clear();
    // Inside a worktree of dux's, under a name an older dux could have given it.
    let stray = worktrees[0].join("stray");
    git(
        &repo,
        &["worktree", "add", "-b", "stray", stray.to_str().unwrap()],
    );

    for (worktree, asked) in [
        (&stray, RemovalAsked::MakerUnknown),
        (&worktrees[0], RemovalAsked::Duxs(BranchRemoval::Keep)),
    ] {
        let admission = engine.admit_manager_removal("p1", worktree, asked);
        let Some(RemovalAdmission::Admitted(ticket)) = admission else {
            panic!("admitted, got {admission:?}");
        };
        ticket.run().expect("the manager removed it");
    }

    let store = &engine.session_store;
    assert!(!worktrees[0].exists() && !stray.exists());
    assert_eq!(
        settled_record_at(store, &worktrees[0]),
        record("created", "at_create", "removed", Some("worktree_manager"))
    );
    assert_eq!(
        settled_record_at(store, &stray),
        record("unknown", "at_removal", "removed", Some("worktree_manager"))
    );
}

/// Puts a directory's write permission back when dropped.
struct WritableAgain(PathBuf);

impl Drop for WritableAgain {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// A removal git could not empty the folder of records the worktree removed
/// with its folder left behind; deleting that left-over folder clears the mark.
#[test]
fn a_folder_a_removal_leaves_behind_is_marked_until_it_is_deleted() {
    use std::os::unix::fs::PermissionsExt;
    if rustix::process::geteuid().is_root() {
        eprintln!(
            "SKIPPED: running as root, so git can empty a directory with no write permission"
        );
        return;
    }
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["held"]);
    engine
        .session_store
        .upsert_project(&crate::config::ProjectConfig {
            id: "p1".to_string(),
            path: repo.to_string_lossy().into_owned(),
            name: None,
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        })
        .unwrap();
    let held = worktrees[0].join("held");
    std::fs::create_dir(&held).unwrap();
    std::fs::write(held.join("lock"), "x").unwrap();
    std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable_again = WritableAgain(held);

    let left = delete_through_pipeline(&mut engine, "s-held", WorktreeOnDelete::Remove, None);

    assert!(left.is_err(), "git emptied a folder it could not write in");
    assert!(worktrees[0].exists());
    assert_eq!(
        settled_record_at(&engine.session_store, &worktrees[0]),
        Record {
            left_behind: true,
            ..record("created", "at_create", "removed", Some("agent_delete"))
        }
    );

    drop(writable_again);
    let admission = engine.admit_leftover_removal("p1", &worktrees[0], Vec::new());
    let Some(crate::leftover_folders::LeftoverAdmission::Admitted(ticket)) = admission else {
        panic!("the delete of the left-over folder was not admitted");
    };
    ticket.run().expect("the left-over folder was deleted");

    assert!(!worktrees[0].exists());
    assert_eq!(
        record_at(&engine.session_store, &worktrees[0]),
        record("created", "at_create", "removed", Some("agent_delete"))
    );
}

/// A removal a start finds for an agent still listed, which dux quit in the middle
/// of, is settled by a look at its folder: with the worktree gone, it was removed.
#[test]
fn a_resumed_removal_of_a_listed_agent_is_settled_by_a_look() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["half"]);
    let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
    engine
        .session_store
        .insert_pending_worktree_removal(&crate::storage::PendingWorktreeRemoval {
            session_id: "s-half".to_string(),
            label: "half".to_string(),
            project_path: repo.to_string_lossy().into_owned(),
            managed: managed.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, Some(false)),
            process_sessions: Vec::new(),
            process_snapshot: Vec::new(),
            process_registry: crate::process_sessions::RegistrySnapshot::default(),
        })
        .unwrap();
    git(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            worktrees[0].to_str().unwrap(),
        ],
    );

    engine.resume_pending_worktree_removals();

    assert_eq!(
        settled_record_at(&engine.session_store, &worktrees[0]),
        record("created", "at_create", "removed", Some("agent_delete"))
    );
    assert_eq!(
        engine
            .session_store
            .load_pending_worktree_removals()
            .unwrap(),
        Vec::new()
    );
}

/// With the database held by another writer from the moment the worktree manager's removal has
/// marked its worktree's record being removed, before git runs, the removal's outcome still
/// comes at once: the settle of the record after git, which needs the database, waits on a
/// thread of its own and lands once the writer lets go.
#[test]
fn the_worktree_managers_outcome_waits_for_no_settle_of_its_record() {
    use crate::worktree_manager::{BranchRemoval, RemovalAdmission, RemovalAsked};
    let (mut engine, _tmp, _repo, worktrees) = engine_with_agents(&["held"]);
    engine.session_store.delete_session("s-held").unwrap();
    engine.sessions.clear();
    let admission =
        engine.admit_manager_removal("p1", &worktrees[0], RemovalAsked::Duxs(BranchRemoval::Keep));
    let Some(RemovalAdmission::Admitted(ticket)) = admission else {
        panic!("admitted, got {admission:?}");
    };
    let writer = SessionStore::open_live(&engine.paths.sessions_db_path).unwrap();
    let (marked_tx, marked) = std::sync::mpsc::channel();
    let (held_tx, held) = std::sync::mpsc::channel::<()>();
    crate::worktree_manager::ONCE_REMOVAL_MARKED
        .lock()
        .unwrap()
        .push((
            worktrees[0].to_string_lossy().into_owned(),
            Box::new(move || {
                let _ = marked_tx.send(());
                let _ = held.recv_timeout(Duration::from_secs(10));
            }),
        ));

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(ticket.run().is_ok());
    });
    marked
        .recv_timeout(Duration::from_secs(10))
        .expect("the removal marked its record");
    writer.run_sql_for_tests("begin immediate");
    let held_before_the_settle = record_at(&writer, &worktrees[0]).state == "removing";
    let _ = held_tx.send(());
    let outcome = rx.recv_timeout(Duration::from_secs(3));
    writer.run_sql_for_tests("rollback");

    assert!(
        held_before_the_settle,
        "the settle landed before the database was held"
    );
    assert_eq!(
        outcome,
        Ok(true),
        "the manager's outcome waited on its record"
    );
    assert!(!worktrees[0].exists());
    assert_eq!(
        settled_record_at(&engine.session_store, &worktrees[0]),
        record("created", "at_create", "removed", Some("worktree_manager"))
    );
}

/// What an agent delete does once git ran, before its outcome is sent, clears the removal's
/// row and comes back at once while the worktree's folder does not answer: the settle of the
/// worktree's record, which looks at that folder, adds no wait, and leaves the record being
/// removed when the folder stays silent.
#[test]
fn an_agent_deletes_outcome_waits_for_no_settle_of_its_record() {
    let (engine, _tmp, repo, worktrees) = engine_with_agents(&["held"]);
    let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
    engine
        .session_store
        .insert_pending_worktree_removal(&crate::storage::PendingWorktreeRemoval {
            session_id: "s-held".to_string(),
            label: "held".to_string(),
            project_path: repo.to_string_lossy().into_owned(),
            managed: managed.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, Some(false)),
            process_sessions: Vec::new(),
            process_snapshot: Vec::new(),
            process_registry: crate::process_sessions::RegistrySnapshot::default(),
        })
        .unwrap();
    let silenced = crate::folder_wait::silence(&worktrees[0]);
    let db = engine.paths.sessions_db_path.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        crate::engine::forget_ran_removal_in(&db, "s-held", &managed.worktree_path);
        let _ = tx.send(());
    });

    let returned = rx.recv_timeout(Duration::from_secs(3));
    silenced.pass_the_wait();

    assert_eq!(
        returned,
        Ok(()),
        "the delete's outcome waited on its record"
    );
    assert_eq!(
        engine
            .session_store
            .load_pending_worktree_removals()
            .unwrap(),
        Vec::new()
    );
    assert_eq!(
        record_at(&engine.session_store, &worktrees[0]).state,
        "removing"
    );
}

/// A removal a start finds for an agent no longer listed, whose folder another agent
/// occupies, is not run; git ran for it before dux stopped, so its worktree's record is
/// settled by a look at its folder and says removed, never still there.
#[test]
fn a_resumed_removal_refused_for_an_occupant_is_settled_by_a_look() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["half"]);
    let managed = engine.sessions[0].workspace.as_managed().unwrap().clone();
    let mut occupant = sample_session("s-occupant", "p1", "half");
    if let Some(occupying) = occupant.workspace.as_managed_mut() {
        occupying.worktree_path = managed.worktree_path.clone();
    }
    engine.sessions = vec![occupant];
    engine
        .session_store
        .insert_pending_worktree_removal(&crate::storage::PendingWorktreeRemoval {
            session_id: "s-half".to_string(),
            label: "half".to_string(),
            project_path: repo.to_string_lossy().into_owned(),
            managed: managed.clone(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, Some(false)),
            process_sessions: Vec::new(),
            process_snapshot: Vec::new(),
            process_registry: crate::process_sessions::RegistrySnapshot::default(),
        })
        .unwrap();
    git(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            worktrees[0].to_str().unwrap(),
        ],
    );

    engine.resume_pending_worktree_removals();

    assert_eq!(
        settled_record_at(&engine.session_store, &worktrees[0]),
        record("created", "at_create", "removed", Some("agent_delete"))
    );
    assert_eq!(
        engine
            .session_store
            .load_pending_worktree_removals()
            .unwrap(),
        Vec::new()
    );
}

/// The settle of a removal whose worktree's folder does not answer gives up once the
/// folder has gone silent and leaves the record being removed, for the next start.
#[test]
fn a_settle_whose_folder_does_not_answer_leaves_the_record_removing() {
    let (engine, _tmp, repo, worktrees) = engine_with_agents(&["far"]);
    let path = worktrees[0].to_string_lossy().into_owned();
    let mark = engine
        .session_store
        .worktree_removing(
            &crate::storage::NewWorktreeRecord {
                project: crate::storage::RecordProject {
                    id: "p1",
                    name: None,
                    path: repo.to_str(),
                },
                path: &path,
                path_in_root: None,
                branch: None,
                branch_origin: None,
            },
            crate::storage::WorktreeStateReason::WorktreeManager,
        )
        .unwrap();
    let silenced = crate::folder_wait::silence(&worktrees[0]);
    let (db, folder) = (engine.paths.sessions_db_path.clone(), worktrees[0].clone());
    let ran = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        crate::agent_job::settle_removal_record(&db, &folder, mark, ran);
        let _ = tx.send(());
    });

    let deadline = Instant::now() + Duration::from_secs(10);
    while crate::folder_wait::looks_waiting_at(&worktrees[0]) == 0 {
        assert!(Instant::now() < deadline, "the settle never looked");
        std::thread::sleep(Duration::from_millis(10));
    }
    silenced.pass_the_wait();

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(()),
        "the settle went on waiting for a silent folder"
    );
    assert_eq!(
        record_at(&engine.session_store, &worktrees[0]),
        record("created", "at_create", "removing", Some("worktree_manager"))
    );
}

/// Deletes dux's worktree at `worktree` by hand, prunes it, and adds the person's own there on
/// branch `mine` with a file of theirs in it, answering that file.
fn put_the_persons_worktree_at(repo: &Path, worktree: &Path) -> PathBuf {
    std::fs::remove_dir_all(worktree).unwrap();
    git(repo, &["worktree", "prune"]);
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "mine",
            worktree.to_str().unwrap(),
        ],
    );
    let theirs = worktree.join("notes.txt");
    std::fs::write(&theirs, "my work").unwrap();
    theirs
}

/// Whether the person's worktree at `worktree`, with its file `theirs` and branch `mine`, is
/// still there and still a worktree of `repo`.
fn the_persons_worktree_is_untouched(repo: &Path, worktree: &Path, theirs: &Path) {
    assert_eq!(std::fs::read_to_string(theirs).unwrap(), "my work");
    assert!(crate::git::branch_exists(repo, "mine").is_some());
    assert!(
        crate::git::list_worktrees(repo)
            .unwrap()
            .iter()
            .any(|listed| listed.path == worktree),
        "the person's worktree is still registered"
    );
}

/// An agent deleted with its worktree, whose worktree the person deleted, pruned and replaced
/// with their own at the same path, goes with its records, and the person's folder, files and
/// branch stay as they were; the delete says why the worktree was kept.
#[test]
fn an_agent_delete_leaves_the_persons_worktree_put_where_its_own_was() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
    let theirs = put_the_persons_worktree_at(&repo, &worktrees[0]);

    let outcome = engine.begin_delete_session("s-swapped", WorktreeOnDelete::Remove, Some(true));
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "{outcome:?}"
    );
    engine.finish_delete_session("s-swapped").unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let reaction = loop {
        assert!(Instant::now() < deadline, "the removal never reported");
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let done = matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. });
        let reaction = engine.process_worker_event(event);
        if done {
            break reaction;
        }
    };

    let crate::engine::EventReaction::WorktreeRemoveKept { reason, .. } = reaction else {
        panic!("the worktree is kept, as no failure: {reaction:?}");
    };
    assert!(
        reason.message().contains("cannot confirm the folder at"),
        "{}",
        reason.message()
    );
    the_persons_worktree_is_untouched(&repo, &worktrees[0], &theirs);
    assert!(engine.session_store.load_sessions().unwrap().is_empty());
}

/// A project deleted with its worktrees, one of whose agents' worktree the person replaced
/// with their own at the same path, leaves the person's folder, files and branch as they were
/// and says so in its final.
#[test]
fn a_project_delete_leaves_the_persons_worktree_put_where_its_agents_was() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
    let theirs = put_the_persons_worktree_at(&repo, &worktrees[0]);

    engine
        .apply(crate::engine::Command::DeleteProject {
            project_id: "p1".to_string(),
            project_name: "p1-name".to_string(),
        })
        .unwrap();
    finish_mount_check(&mut engine);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut said: Vec<String> = Vec::new();
    while !said.iter().any(|said| said.contains("Deleted project")) {
        assert!(Instant::now() < deadline, "the project delete never ended");
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let reaction = engine.process_worker_event(event);
        if !matches!(reaction, crate::engine::EventReaction::Nothing) {
            said.push(format!("{reaction:?}"));
        }
    }

    the_persons_worktree_is_untouched(&repo, &worktrees[0], &theirs);
    assert!(engine.session_store.load_sessions().unwrap().is_empty());
    assert!(
        said.iter()
            .any(|said| said.contains("dux cannot confirm the folder at")),
        "{said:?}"
    );
}

/// How the person put their own worktree where an agent's was.
#[derive(Clone, Copy, Debug)]
enum PersonsSwap {
    /// On a branch of their own, `mine`.
    OwnBranch,
    /// On a branch they made under the name of dux's, which they deleted first.
    DuxsNameReused,
}

impl PersonsSwap {
    /// The branch the person's worktree is on.
    fn branch(self, duxs: &str) -> String {
        match self {
            Self::OwnBranch => "mine".to_string(),
            Self::DuxsNameReused => duxs.to_string(),
        }
    }
}

/// The person removes dux's worktree at `worktree`, on branch `duxs`, by hand, adds their own
/// at the same path as `swap` says, with a commit of their own on it, and then its folder goes
/// missing, as on a disk that is not mounted, with no look in between; answers the name of
/// git's entry for the person's worktree.
fn the_persons_worktree_goes_missing(
    repo: &Path,
    worktree: &Path,
    duxs: &str,
    swap: PersonsSwap,
) -> String {
    std::fs::remove_dir_all(worktree).unwrap();
    git(repo, &["worktree", "prune"]);
    if let PersonsSwap::DuxsNameReused = swap {
        git(repo, &["branch", "-D", duxs]);
        // The person makes theirs later than dux made the agent, as anyone does.
        std::thread::sleep(Duration::from_millis(1100));
    }
    git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &swap.branch(duxs),
            worktree.to_str().unwrap(),
        ],
    );
    git(
        worktree,
        &[
            "-c",
            "user.email=t@example.com",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "my work",
        ],
    );
    let entry = std::fs::read_to_string(worktree.join(".git")).unwrap();
    let entry = Path::new(entry.trim().trim_start_matches("gitdir: "))
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    std::fs::remove_dir_all(worktree).unwrap();
    entry
}

/// git's registration of the worktree at `worktree`, its entry `entry` and `branch` are all
/// still in `repo`.
fn git_still_has_the_persons_worktree(repo: &Path, worktree: &Path, entry: &str, branch: &str) {
    assert!(
        crate::git::list_worktrees(repo)
            .unwrap()
            .iter()
            .any(|listed| listed.path == worktree),
        "git still registers the person's worktree"
    );
    assert!(
        repo.join(".git/worktrees").join(entry).is_dir(),
        "git's entry for it is still there"
    );
    assert!(
        crate::git::branch_exists(repo, branch).is_some(),
        "the person's branch {branch} is still there"
    );
}

/// The delete dialog's request with every box ticked over every branch it offers for agent
/// `session_id`, read as the dialog reads it.
fn ticking_everything_offered(
    engine: &Engine,
    session_id: &str,
) -> crate::branch_history::BranchDeleteRequest {
    use crate::branch_history::{BoxAnswer, BranchDeleteRequest, BranchRole, PinnedBranch};
    let offer = crate::branch_history::delete_branch_offer(
        &engine
            .branch_delete_inputs(session_id)
            .expect("the dialog's inputs"),
    );
    let pin = |branch: &crate::branch_history::OfferedBranch| PinnedBranch {
        name: branch.name.clone(),
        oid: branch.oid.clone(),
    };
    BranchDeleteRequest {
        current: BoxAnswer::Delete(offer.current.iter().map(pin).collect()),
        others: BoxAnswer::Delete(offer.others.iter().map(pin).collect()),
        offered: offer
            .current
            .iter()
            .map(|branch| (BranchRole::Current, branch.name.clone()))
            .chain(
                offer
                    .others
                    .iter()
                    .map(|branch| (BranchRole::Other, branch.name.clone())),
            )
            .collect(),
    }
}

/// Deletes agent `session_id` with its worktree and `branches`, answering what the removal
/// reported.
fn delete_with(
    engine: &mut Engine,
    session_id: &str,
    branches: &crate::branch_history::BranchDeleteRequest,
) -> crate::engine::EventReaction {
    let outcome = engine.begin_delete_session_with(session_id, WorktreeOnDelete::Remove, branches);
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "{outcome:?}"
    );
    engine.finish_delete_session(session_id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < deadline, "the removal never reported");
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let done = matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. });
        let reaction = engine.process_worker_event(event);
        if done {
            return reaction;
        }
    }
}

/// An agent deleted with its worktree and every branch box ticked, after the person put their
/// own worktree where the agent's was and its folder then went missing with no look in
/// between, goes with its records; git's registration of the person's worktree, its entry and
/// the person's branch stay, whether that branch is their own or reuses dux's name, and the
/// delete says the folder is not there and what dux left.
#[test]
fn an_agent_delete_leaves_the_persons_worktree_whose_folder_is_gone() {
    for swap in [PersonsSwap::OwnBranch, PersonsSwap::DuxsNameReused] {
        let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
        let worktree = &worktrees[0];
        let entry = the_persons_worktree_goes_missing(&repo, worktree, "swapped", swap);

        let ticked = ticking_everything_offered(&engine, "s-swapped");
        let reaction = delete_with(&mut engine, "s-swapped", &ticked);

        git_still_has_the_persons_worktree(&repo, worktree, &entry, &swap.branch("swapped"));
        assert!(engine.session_store.load_sessions().unwrap().is_empty());
        let crate::engine::EventReaction::WorktreeRemoveKept { reason, .. } = reaction else {
            panic!("{swap:?}: the delete is no failure: {reaction:?}");
        };
        let said = reason.message();
        for part in ["is not there", "registration", "worktree manager"] {
            assert!(said.contains(part), "{swap:?}: {said}");
        }
    }
}

/// An agent deleted with its worktree and its branch box ticked, whose folder is not there
/// while git still registers it, deletes the branch dux created for it when no worktree git
/// registers has it checked out, and leaves the registration.
#[test]
fn an_agent_delete_with_its_folder_gone_deletes_only_duxs_branch_not_checked_out() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
    let worktree = &worktrees[0];
    let entry =
        the_persons_worktree_goes_missing(&repo, worktree, "swapped", PersonsSwap::OwnBranch);

    let ticked = ticking_everything_offered(&engine, "s-swapped");
    let reaction = delete_with(&mut engine, "s-swapped", &ticked);

    git_still_has_the_persons_worktree(&repo, worktree, &entry, "mine");
    assert!(
        crate::git::branch_exists(&repo, "swapped").is_none(),
        "dux's own branch goes, as asked: {reaction:?}"
    );
}

/// An agent deleted with its worktree and its branch box ticked, whose own worktree the person
/// deleted and pruned, says the worktree was already gone, not that dux left a folder, and
/// deletes the branch dux created for it.
#[test]
fn an_agent_delete_whose_worktree_was_already_gone_says_so() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["pruned"]);
    let worktree = &worktrees[0];
    let ticked = ticking_everything_offered(&engine, "s-pruned");
    std::fs::remove_dir_all(worktree).unwrap();
    git(&repo, &["worktree", "prune"]);
    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
    assert_eq!(record_at(&engine.session_store, worktree).state, "gone");

    let reaction = delete_with(&mut engine, "s-pruned", &ticked);

    let crate::engine::EventReaction::WorktreeRemoveKept { reason, .. } = reaction else {
        panic!("the delete is no failure: {reaction:?}");
    };
    let said = reason.message();
    assert!(said.contains("already gone"), "{said}");
    assert!(!said.contains("left the folder"), "{said}");
    assert!(
        crate::git::branch_exists(&repo, "pruned").is_none(),
        "{said}"
    );
}

/// An agent deleted with its worktree and every branch box ticked, after the person put their
/// own worktree where the agent's was, leaves the person's folder, git's registration of it
/// and their branch, deletes the branch dux created for the agent, which no worktree has
/// checked out, and says what became of the folder, the registration and the branch; whether
/// or not a look marked the record replaced first.
#[test]
fn an_agent_delete_whose_worktree_was_replaced_deletes_duxs_branch_and_says_what_it_left() {
    for looked_first in [false, true] {
        let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
        let worktree = &worktrees[0];
        let theirs = put_the_persons_worktree_at(&repo, worktree);
        if looked_first {
            crate::worktree_manager::look_at_records(
                &engine.paths.sessions_db_path,
                &engine.projects[0],
                &crate::worktree_ops::WorktreeOps::new(),
            );
            assert_eq!(
                record_at(&engine.session_store, worktree).reason.as_deref(),
                Some("replaced")
            );
        }

        let ticked = ticking_everything_offered(&engine, "s-swapped");
        let reaction = delete_with(&mut engine, "s-swapped", &ticked);

        the_persons_worktree_is_untouched(&repo, worktree, &theirs);
        assert!(
            crate::git::branch_exists(&repo, "swapped").is_none(),
            "looked first {looked_first}: dux's own branch goes, as asked: {reaction:?}"
        );
        let crate::engine::EventReaction::WorktreeRemoveKept { reason, .. } = reaction else {
            panic!("looked first {looked_first}: the delete is no failure: {reaction:?}");
        };
        let said = reason.message();
        for part in [
            "cannot confirm the folder at",
            "left the folder",
            "git still registers a worktree there",
            "worktree manager",
            "deleted its branch",
        ] {
            assert!(said.contains(part), "looked first {looked_first}: {said}");
        }
    }
}

/// An agent delete over a worktree a look found replaced deletes the branch dux created for the
/// agent only once whatever holds the worktree's path has let go of it, as for a folder that is
/// gone.
#[test]
fn an_agent_delete_whose_worktree_was_replaced_waits_for_the_path_before_its_branch() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
    let worktree = worktrees[0].clone();
    put_the_persons_worktree_at(&repo, &worktree);
    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
    let ops = engine.worktree_ops().clone();
    let hold = ops
        .hold(&worktree, crate::worktree_ops::WorktreeOpKind::EditorWrite)
        .expect("hold the path");
    let ticked = ticking_everything_offered(&engine, "s-swapped");
    let repo_seen = repo.clone();
    let let_go = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let there = crate::git::branch_exists(&repo_seen, "swapped").is_some();
        drop(hold);
        there
    });

    let reaction = delete_with(&mut engine, "s-swapped", &ticked);

    assert!(
        let_go.join().unwrap(),
        "the branch was deleted while the path was held: {reaction:?}"
    );
    assert!(
        crate::git::branch_exists(&repo, "swapped").is_none(),
        "{reaction:?}"
    );
}

/// Applies `command` as a client that follows it, and processes what the engine's workers send,
/// as the server does, until its record ends; answers the record and every status it raised.
fn followed(
    engine: &mut Engine,
    command: crate::wire::WireCommand,
    kind: crate::operations::OperationKind,
) -> (
    crate::operations::OperationView,
    Vec<crate::wire::WireStatus>,
) {
    let outcome = engine.apply_wire_operation(command, kind).unwrap();
    let id = outcome.operation_id.clone().expect("an operation id");
    let mut statuses: Vec<_> = outcome.status.into_iter().collect();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        // A surface ends the records waiting on a keyed final as it lands.
        for status in &statuses {
            if status.tone != "busy"
                && let Some(key) = &status.key
            {
                engine.operations.finish_by_key(
                    key,
                    crate::statusline::StatusTone::from_wire(&status.tone),
                    &status.message,
                    status.segments.as_deref(),
                    Instant::now(),
                );
            }
        }
        let view = engine.operations.view(&id, Instant::now()).unwrap();
        if view.state != crate::operations::OperationState::Running {
            return (view, statuses);
        }
        assert!(
            Instant::now() < deadline,
            "the change never ended: {view:?}"
        );
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let reaction = engine.process_worker_event(event);
        statuses.extend(engine.drive_delete_followup(&reaction));
        statuses.extend(crate::wire::wire_statuses_from_reaction(&reaction));
    }
}

/// The delete dialog's answers with its first box ticked over the branch it offers for agent
/// `session_id`, as the browser sends them.
fn ticking_the_current_branch(
    engine: &Engine,
    session_id: &str,
) -> crate::branch_history::BranchAnswersWire {
    let offer = crate::branch_history::delete_branch_offer(
        &engine
            .branch_delete_inputs(session_id)
            .expect("the dialog's inputs"),
    );
    let current = offer.current.expect("the agent's branch is offered");
    crate::branch_history::BranchAnswersWire {
        current: Some(crate::branch_history::BoxWire {
            delete: true,
            branches: vec![crate::branch_history::PinnedBranch {
                name: current.name.clone(),
                oid: current.oid.clone(),
            }],
            unchecked: None,
            offered: vec![current.name],
        }),
        others: None,
    }
}

/// Deletes the worktree of agent `name` by hand and prunes it, as the person does.
fn deleted_and_pruned(engine: &Engine, repo: &Path, worktree: &Path) {
    std::fs::remove_dir_all(worktree).unwrap();
    git(repo, &["worktree", "prune"]);
    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
}

/// The parts a record names for `worktree` and for `branch`.
fn worktree_and_branch_parts(
    view: &crate::operations::OperationView,
    worktree: &Path,
    branch: &str,
) -> Vec<(crate::operations::PartKind, crate::operations::PartOutcome)> {
    view.parts
        .iter()
        .filter(|part| part.subject == worktree.to_str().unwrap() || part.subject == branch)
        .map(|part| (part.part, part.outcome))
        .collect()
}

/// An agent deleted with its worktree and its branch, whose worktree the person deleted and
/// pruned, ends as a success that is not left on screen, and its record says the worktree was
/// already gone and the branch deleted.
#[test]
fn an_agent_delete_whose_worktree_was_already_gone_is_a_success_and_its_record_says_so() {
    use crate::operations::{PartKind, PartOutcome};
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["pruned"]);
    let worktree = &worktrees[0];
    deleted_and_pruned(&engine, &repo, worktree);
    let branches = ticking_the_current_branch(&engine, "s-pruned");

    let (view, statuses) = followed(
        &mut engine,
        crate::wire::WireCommand::DeleteSession {
            session_id: "s-pruned".to_string(),
            delete_worktree: true,
            delete_branch: None,
            branches: Some(branches),
            delete_folder: None,
        },
        crate::operations::OperationKind::AgentDelete,
    );

    let last = statuses.last().expect("the delete's final");
    assert!(last.message.contains("already gone"), "{statuses:?}");
    assert_eq!(last.tone, "info", "{statuses:?}");
    assert!(!last.sticky, "{statuses:?}");
    assert!(crate::git::branch_exists(&repo, "pruned").is_none());
    assert_eq!(
        worktree_and_branch_parts(&view, worktree, "pruned"),
        vec![
            (PartKind::Worktree, PartOutcome::AlreadyGone),
            (PartKind::Branch, PartOutcome::Deleted),
        ],
        "{view:?}"
    );
}

/// An agent deleted with its worktree and its branch, whose worktree the person deleted and
/// pruned, and whose ticked branch moved after the dialog showed it, ends as a warning that
/// stays and names the branch and why it stays, though the worktree was already gone.
#[test]
fn an_agent_delete_whose_worktree_was_already_gone_and_whose_ticked_branch_stayed_warns() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["moved"]);
    let worktree = &worktrees[0];
    deleted_and_pruned(&engine, &repo, worktree);
    let branches = ticking_the_current_branch(&engine, "s-moved");
    let said = |args: &[&str]| {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let tree = said(&["rev-parse", "refs/heads/moved^{tree}"]);
    let on = said(&[
        "commit-tree",
        &tree,
        "-p",
        "refs/heads/moved",
        "-m",
        "moved on",
    ]);
    git(&repo, &["update-ref", "refs/heads/moved", &on]);

    let (_view, statuses) = followed(
        &mut engine,
        crate::wire::WireCommand::DeleteSession {
            session_id: "s-moved".to_string(),
            delete_worktree: true,
            delete_branch: None,
            branches: Some(branches),
            delete_folder: None,
        },
        crate::operations::OperationKind::AgentDelete,
    );

    let last = statuses.last().expect("the delete's final");
    assert_eq!(last.tone, "warning", "{statuses:?}");
    assert!(last.sticky, "{statuses:?}");
    assert!(last.message.contains("moved"), "{statuses:?}");
    assert!(last.message.contains("stays"), "{statuses:?}");
    assert!(crate::git::branch_exists(&repo, "moved").is_some());
}

/// An agent deleted with its worktree, whose worktree the person deleted and pruned and whose
/// branch box the person left unticked, ends as a success that is not left on screen, and the
/// branch stays.
#[test]
fn an_agent_delete_whose_worktree_was_already_gone_and_whose_branch_was_kept_is_a_success() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["kept"]);
    deleted_and_pruned(&engine, &repo, &worktrees[0]);
    let mut branches = ticking_the_current_branch(&engine, "s-kept");
    let current = branches.current.as_mut().expect("the first box");
    current.delete = false;
    current.branches.clear();

    let (_view, statuses) = followed(
        &mut engine,
        crate::wire::WireCommand::DeleteSession {
            session_id: "s-kept".to_string(),
            delete_worktree: true,
            delete_branch: None,
            branches: Some(branches),
            delete_folder: None,
        },
        crate::operations::OperationKind::AgentDelete,
    );

    let last = statuses.last().expect("the delete's final");
    assert!(last.message.contains("already gone"), "{statuses:?}");
    assert_eq!(last.tone, "info", "{statuses:?}");
    assert!(!last.sticky, "{statuses:?}");
    assert!(crate::git::branch_exists(&repo, "kept").is_some());
}

/// A project deleted with its worktrees, one of which the person deleted and pruned and whose
/// agent works on a branch dux did not create, ends as a success that is not left on screen:
/// nobody asked for that branch to go, so its staying is no reason to warn.
#[test]
fn a_project_delete_whose_worktree_was_already_gone_and_whose_branch_nobody_asked_for_is_a_success()
 {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["theirs"]);
    let session = engine.sessions.first_mut().expect("the agent");
    session
        .workspace
        .as_managed_mut()
        .expect("a managed agent")
        .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
    let session = session.clone();
    engine.session_store.upsert_session(&session).unwrap();
    deleted_and_pruned(&engine, &repo, &worktrees[0]);

    let (_view, statuses) = followed(
        &mut engine,
        crate::wire::WireCommand::DeleteProject {
            project_id: "p1".to_string(),
        },
        crate::operations::OperationKind::ProjectRemove,
    );

    let last = statuses
        .iter()
        .rev()
        .find(|status| status.message.contains("Deleted project"))
        .expect("the delete's final");
    assert!(last.message.contains("already gone"), "{statuses:?}");
    assert_eq!(last.tone, "info", "{statuses:?}");
    assert!(!last.sticky, "{statuses:?}");
    assert!(crate::git::branch_exists(&repo, "theirs").is_some());
}

/// A project deleted with its worktrees, one of which the person deleted and pruned, ends as a
/// success that is not left on screen, and its record says that worktree was already gone and
/// its branch deleted.
#[test]
fn a_project_delete_whose_worktree_was_already_gone_is_a_success_and_its_record_says_so() {
    use crate::operations::{PartKind, PartOutcome};
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["pruned"]);
    let worktree = &worktrees[0];
    deleted_and_pruned(&engine, &repo, worktree);

    let (view, statuses) = followed(
        &mut engine,
        crate::wire::WireCommand::DeleteProject {
            project_id: "p1".to_string(),
        },
        crate::operations::OperationKind::ProjectRemove,
    );

    let last = statuses
        .iter()
        .rev()
        .find(|status| status.message.contains("Deleted project"))
        .expect("the delete's final");
    assert!(last.message.contains("already gone"), "{statuses:?}");
    assert_eq!(last.tone, "info", "{statuses:?}");
    assert!(!last.sticky, "{statuses:?}");
    assert_eq!(
        worktree_and_branch_parts(&view, worktree, "pruned"),
        vec![
            (PartKind::Worktree, PartOutcome::AlreadyGone),
            (PartKind::Branch, PartOutcome::Deleted),
        ],
        "{view:?}"
    );
}

/// An agent deleted with its worktree, whose folder is gone while git still registers it, and
/// whose project is removed while the removal runs, sends nobody to the project's worktree
/// manager, which went with the project: it names git's own command instead.
#[test]
fn a_delete_whose_project_went_meanwhile_points_at_git_not_the_worktree_manager() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_agents(&["gone"]);
    std::fs::remove_dir_all(&worktrees[0]).unwrap();
    let outcome = engine.begin_delete_session_with(
        "s-gone",
        WorktreeOnDelete::Remove,
        &crate::branch_history::BranchDeleteRequest::unasked(),
    );
    assert!(
        matches!(
            outcome,
            crate::engine::BeginDeleteSessionOutcome::AsyncStarted { .. }
        ),
        "{outcome:?}"
    );
    engine.finish_delete_session("s-gone").unwrap();
    engine.projects.clear();

    let deadline = Instant::now() + Duration::from_secs(60);
    let reaction = loop {
        assert!(Instant::now() < deadline, "the removal never reported");
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let done = matches!(event, WorkerEvent::WorktreeRemoveCompleted { .. });
        let reaction = engine.process_worker_event(event);
        if done {
            break reaction;
        }
    };

    let crate::engine::EventReaction::WorktreeRemoveKept { reason, .. } = reaction else {
        panic!("the delete is no failure: {reaction:?}");
    };
    let said = reason.message();
    assert!(said.contains("git worktree remove"), "{said}");
    assert!(!said.contains("worktree manager"), "{said}");
}

/// A recreate of an agent's working copy after the person put their own worktree where the
/// agent's was and its folder then went missing refuses: git's registration of the person's
/// worktree, its entry and the person's branch stay, whether that branch is their own or
/// reuses dux's name.
#[test]
fn a_recreate_leaves_the_persons_worktree_whose_folder_is_gone() {
    for swap in [PersonsSwap::OwnBranch, PersonsSwap::DuxsNameReused] {
        let (engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
        let worktree = &worktrees[0];
        let entry = the_persons_worktree_goes_missing(&repo, worktree, "swapped", swap);

        let refused = crate::working_copy::recreate_working_copy(
            &repo,
            worktree,
            "swapped",
            "main",
            &engine.recreate_owner("s-swapped").expect("a managed agent"),
        )
        .expect_err("the recreate refuses");

        git_still_has_the_persons_worktree(&repo, worktree, &entry, &swap.branch("swapped"));
        assert!(
            !worktree.exists(),
            "{swap:?}: nothing was checked out there"
        );
        assert!(
            format!("{refused:#}").contains("dux cannot show it created for this agent"),
            "{swap:?}: {refused:#}"
        );
    }
}

/// A recreate of an agent's working copy whose record a look found replaced by another
/// folder refuses with a sentence and checks nothing out; one whose record a look found
/// deleted and pruned, with nothing at its path, starts.
#[test]
fn a_recreate_refuses_a_replaced_record_and_not_one_seen_missing() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["pruned", "replaced"]);
    for worktree in &worktrees {
        std::fs::remove_dir_all(worktree).unwrap();
    }
    git(&repo, &["worktree", "prune"]);
    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
    engine
        .session_store
        .conn
        .execute(
            "update worktree_records set state_reason = 'replaced' where path = ?1",
            params![worktrees[1].to_str().unwrap()],
        )
        .unwrap();
    for id in ["s-pruned", "s-replaced"] {
        let _ = engine.process_worker_event(WorkerEvent::FolderRepoStatusReady {
            session_id: id.to_string(),
            status: crate::git::FolderRepoStatus::Missing,
            looked: Instant::now(),
            probe: None,
        });
    }

    let refused = engine
        .begin_recreate_working_copy("s-replaced", crate::engine::TabsAfterRecreate::Leave)
        .expect_err("the recreate refuses");
    let started =
        engine.begin_recreate_working_copy("s-pruned", crate::engine::TabsAfterRecreate::Leave);

    assert!(!worktrees[1].exists());
    assert!(
        format!("{refused:#}").contains("cannot confirm is the one it made"),
        "{refused:#}"
    );
    assert!(started.is_ok(), "{started:?}");
}

/// A project deleted with its worktrees, after the person put their own worktree where one of
/// its agents' was and its folder then went missing, leaves git's registration of the
/// person's worktree, its entry and the person's branch, and says what it left.
#[test]
fn a_project_delete_leaves_the_persons_worktree_whose_folder_is_gone() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_agents(&["swapped"]);
    let worktree = &worktrees[0];
    let entry =
        the_persons_worktree_goes_missing(&repo, worktree, "swapped", PersonsSwap::OwnBranch);

    engine
        .apply(crate::engine::Command::DeleteProject {
            project_id: "p1".to_string(),
            project_name: "p1-name".to_string(),
        })
        .unwrap();
    finish_mount_check(&mut engine);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut said: Vec<String> = Vec::new();
    while !said.iter().any(|said| said.contains("Deleted project")) {
        assert!(Instant::now() < deadline, "the project delete never ended");
        for removal in engine.reap_terminating_ptys().removals {
            let _ = engine.dispatch_deferred_worktree_removal(removal);
        }
        let Ok(event) = engine.worker_rx.recv_timeout(Duration::from_millis(50)) else {
            continue;
        };
        let reaction = engine.process_worker_event(event);
        if !matches!(reaction, crate::engine::EventReaction::Nothing) {
            said.push(format!("{reaction:?}"));
        }
    }

    git_still_has_the_persons_worktree(&repo, worktree, &entry, "mine");
    assert!(engine.session_store.load_sessions().unwrap().is_empty());
    assert!(
        said.iter()
            .any(|said| said.contains("is not there") && said.contains("git worktree remove")),
        "{said:?}"
    );
}
