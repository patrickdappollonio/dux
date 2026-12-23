//! Worktree records held against the disk: the read of dux's worktrees folder reaching
//! every connection, and the looks that bring a record that went wrong back to the truth.

use super::*;

/// The origin and state of every worktree record, oldest first.
fn records(store: &SessionStore) -> Vec<(String, String)> {
    let mut stmt = store
        .conn
        .prepare("select origin, state from worktree_records order by id")
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// A connection opened while the read of the worktrees folder does not answer, as the
/// engine's own is at a start on a slow disk, matches a worktree by its place under the
/// folder once the read has answered; dux.log says the slow read once.
#[test]
fn a_connection_opened_while_the_worktrees_folder_is_silent_matches_by_place_once_it_answers() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (config, disk) = (base.join("dux"), base.join("disk"));
    for folder in [&config, &disk] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let spelled = config.join("worktrees");
    std::os::unix::fs::symlink(&disk, &spelled).unwrap();
    let db = config.join("sessions.sqlite3");
    let silenced = crate::folder_wait::silence(&spelled);

    let (store, logged) = crate::logger::capture_for_test(|| {
        let store = SessionStore::open(&db).unwrap();
        drop(SessionStore::open_live(&db).unwrap());
        store
    });
    let in_folder = spelled.join("p/otter");
    store
        .record_worktree(
            &NewWorktreeRecord {
                project: RecordProject {
                    id: "p1",
                    name: None,
                    path: Some("/code/p1"),
                },
                path: in_folder.to_str().unwrap(),
                path_in_root: None,
                branch: Some("otter"),
                branch_origin: Some(WorktreeBranchOrigin::Created),
            },
            WorktreeOrigin::Created,
            WorktreeRecordedHow::AtCreate,
        )
        .unwrap();
    drop(silenced);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !read_roots()
        .as_ref()
        .is_some_and(|read| read.contains_key(&spelled))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "the read never answered"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    let as_git_names_it = disk.join("p/otter");
    store
        .worktree_removing(
            &NewWorktreeRecord {
                project: RecordProject {
                    id: "p1",
                    name: None,
                    path: Some("/code/p1"),
                },
                path: as_git_names_it.to_str().unwrap(),
                path_in_root: None,
                branch: None,
                branch_origin: None,
            },
            WorktreeStateReason::WorktreeManager,
        )
        .unwrap();

    assert_eq!(
        records(&store),
        [("created".to_string(), "removing".to_string())]
    );
    let said: Vec<_> = logged
        .iter()
        .filter(|line| line.contains(spelled.to_str().unwrap()))
        .collect();
    assert_eq!(said.len(), 1, "{logged:?}");
}

/// An engine with project `p1` over a real repository, stored with its path, and one dux
/// worktree with its record for each of `names`, under `worktrees/p1-name/<name>`; no agent
/// is in memory, so a start looks at none of their folders.
fn engine_with_records(
    names: &[&str],
) -> (
    crate::engine::Engine,
    crate::test_scratch::ScratchDir,
    std::path::PathBuf,
    Vec<std::path::PathBuf>,
) {
    use crate::engine::test_support::{agent_worktree, repo, sample_project, test_engine};
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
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
    engine
        .projects
        .push(sample_project("p1", repo.to_str().unwrap()));
    let real = tmp.path().canonicalize().unwrap();
    let worktrees = names
        .iter()
        .map(|name| agent_worktree(&mut engine, &real, &repo, name))
        .collect();
    for session in std::mem::take(&mut engine.sessions) {
        engine.session_store.create_session(&session).unwrap();
    }
    (engine, tmp, repo, worktrees)
}

/// The state of the newest record at `path`, and why it last changed.
fn state_at(store: &SessionStore, path: &std::path::Path) -> (String, Option<String>) {
    store
        .conn
        .query_row(
            "select state, state_reason from worktree_records where path = ?1 \
             order by id desc limit 1",
            rusqlite::params![path.to_str().unwrap()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

fn state(state: &str, reason: Option<&str>) -> (String, Option<String>) {
    (state.to_string(), reason.map(str::to_string))
}

/// Hand what the engine's start waits for to it until the record at `path` is `wanted`.
fn start_until(
    engine: &mut crate::engine::Engine,
    path: &std::path::Path,
    wanted: &(String, Option<String>),
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while state_at(&engine.session_store, path) != *wanted {
        assert!(
            std::time::Instant::now() < deadline,
            "the start never held the record at {}",
            path.display()
        );
        engine.poll_start_folders();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// At a start, a worktree the person deleted by hand and pruned is gone, seen missing; one
/// git lists no more whose folder does not answer is left as its record says; and one marked
/// gone that git lists again, its folder there, is present again.
#[test]
fn a_start_holds_each_record_against_what_git_lists() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["byhand", "far", "back"]);
    let [byhand, far, back] = &worktrees[..] else {
        unreachable!()
    };
    std::fs::remove_dir_all(byhand).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    crate::engine::test_support::git(
        &repo,
        &["worktree", "remove", "--force", far.to_str().unwrap()],
    );
    let back_record = engine
        .session_store
        .conn
        .query_row(
            "select id from worktree_records where path = ?1",
            rusqlite::params![back.to_str().unwrap()],
            |row| row.get(0),
        )
        .map(WorktreeRecordId)
        .unwrap();
    engine
        .session_store
        .note_worktree_look(back_record, WorktreeLook::Missing)
        .unwrap();
    let silenced = crate::folder_wait::silence(far);

    engine.normalize_restored_sessions();
    // One write holds every record of the repository, so the first changed is all of them.
    start_until(&mut engine, byhand, &state("gone", Some("seen_missing")));
    drop(silenced);

    let store = &engine.session_store;
    assert_eq!(state_at(store, far), state("present", None));
    assert_eq!(state_at(store, back), state("present", None));
}

/// The worktree manager's listing holds the records against the answer git gave it: a
/// worktree removed by hand is gone.
#[test]
fn the_worktree_managers_listing_holds_each_record_against_what_git_lists() {
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["byhand", "kept"]);
    crate::engine::test_support::git(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            worktrees[0].to_str().unwrap(),
        ],
    );

    crate::worktree_manager::list_manageable_worktrees(
        &engine.projects[0],
        &engine.paths,
        &[],
        &crate::worktree_ops::WorktreeOps::new(),
    )
    .unwrap();

    let store = &engine.session_store;
    assert_eq!(
        state_at(store, &worktrees[0]),
        state("gone", Some("seen_missing"))
    );
    assert_eq!(state_at(store, &worktrees[1]), state("present", None));
}

/// The adopt picker's listing holds the records against the answer git gave it: a worktree
/// removed by hand is gone once the picker has its rows.
#[test]
fn the_adopt_pickers_listing_holds_each_record_against_what_git_lists() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["byhand"]);
    crate::engine::test_support::git(
        &repo,
        &[
            "worktree",
            "remove",
            "--force",
            worktrees[0].to_str().unwrap(),
        ],
    );

    let project = engine.projects[0].clone();
    engine.spawn_project_worktrees_worker(project, None);
    let listed = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the picker's rows");

    assert!(
        matches!(
            listed,
            crate::worker::WorkerEvent::ProjectWorktreesReady { result: Ok(_), .. }
        ),
        "{listed:?}"
    );
    assert_eq!(
        state_at(&engine.session_store, &worktrees[0]),
        state("gone", Some("seen_missing"))
    );
}

/// A way a removal left a record saying present for the worktree it took, built with the
/// writes the code that leaves it so makes.
type LeftWrong = fn(&crate::engine::Engine, &std::path::Path, &std::path::Path);

/// Two agents share one worktree and both are deleted: the second delete's settle lands while
/// the first removal still runs, and the first removal's settle names a mark no longer the newest.
fn two_removals_overlap(
    engine: &crate::engine::Engine,
    repo: &std::path::Path,
    worktree: &std::path::Path,
) {
    let store = &engine.session_store;
    pending_removal(store, repo, worktree, "s-shared");
    pending_removal(store, repo, worktree, "s-shared-too");
    store
        .delete_pending_worktree_removal_settled("s-shared-too", Some(WorktreeLook::There))
        .unwrap();
    remove(repo, worktree);
    let first = store
        .delete_pending_worktree_removal_settled("s-shared", None)
        .unwrap()
        .expect("a mark");
    store
        .settle_removed_worktree(first, WorktreeLook::Missing)
        .unwrap();
}

/// A removal refused at dispatch, while an earlier removal of the same worktree runs, settles
/// the newest mark as still there with no look.
fn a_refused_removal_beside_a_running_one(
    engine: &crate::engine::Engine,
    repo: &std::path::Path,
    worktree: &std::path::Path,
) {
    let store = &engine.session_store;
    pending_removal(store, repo, worktree, "s-shared");
    pending_removal(store, repo, worktree, "s-shared-too");
    remove(repo, worktree);
    store
        .delete_pending_worktree_removal_settled("s-shared-too", Some(WorktreeLook::There))
        .unwrap();
    let first = store
        .delete_pending_worktree_removal_settled("s-shared", None)
        .unwrap()
        .expect("a mark");
    store
        .settle_removed_worktree(first, WorktreeLook::Missing)
        .unwrap();
}

/// The worktree manager's first record write was skipped on a busy database, so its removal
/// has no mark to settle.
fn a_manager_removal_with_no_mark(
    _: &crate::engine::Engine,
    repo: &std::path::Path,
    worktree: &std::path::Path,
) {
    remove(repo, worktree);
}

/// A create's rollback removed the worktree it made and could not look afterwards.
fn a_rollback_that_could_not_look(
    engine: &crate::engine::Engine,
    repo: &std::path::Path,
    worktree: &std::path::Path,
) {
    let store = &engine.session_store;
    let claim = store
        .claim_worktree_record(&NewWorktreeRecord {
            project: RecordProject {
                id: "p1",
                name: None,
                path: repo.to_str(),
            },
            path: worktree.to_str().unwrap(),
            path_in_root: None,
            branch: Some("otter"),
            branch_origin: Some(WorktreeBranchOrigin::Created),
        })
        .unwrap();
    store
        .worktree_record_made(claim, worktree.to_str().unwrap(), None)
        .unwrap();
    remove(repo, worktree);
}

/// An older dux left a pending removal for a worktree whose record already existed, which the
/// update keeps present with no mark, and the resumed removal took the worktree.
fn an_older_duxs_pending_removal(
    engine: &crate::engine::Engine,
    repo: &std::path::Path,
    worktree: &std::path::Path,
) {
    engine
        .session_store
        .conn
        .execute(
            "insert into pending_worktree_removals (session_id, label, project_id, \
             project_path, worktree_path, source_branch, branch_name, initial_branch, \
             branch_provenance, created_at) values ('s-old', 'old', 'p1', ?1, ?2, \
             'main', 'shared', 'shared', 'created_by_dux', '2026-01-01T00:00:00Z')",
            rusqlite::params![repo.to_str().unwrap(), worktree.to_str().unwrap()],
        )
        .unwrap();
    let reopened = SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    remove(repo, worktree);
    reopened
        .delete_pending_worktree_removal_settled("s-old", Some(WorktreeLook::Missing))
        .unwrap();
}

/// Each way a removal left a record saying present for the worktree it took ends true after
/// the next look.
#[test]
fn every_record_a_removal_left_wrong_is_true_after_the_next_look() {
    let cases: [(&str, LeftWrong); 5] = [
        ("two removals of one worktree overlap", two_removals_overlap),
        (
            "a removal refused while another runs",
            a_refused_removal_beside_a_running_one,
        ),
        (
            "a manager removal with no mark",
            a_manager_removal_with_no_mark,
        ),
        (
            "a rollback that could not look",
            a_rollback_that_could_not_look,
        ),
        (
            "a pending removal an older dux left",
            an_older_duxs_pending_removal,
        ),
    ];
    let mut still_wrong = Vec::new();
    for (case, left_wrong) in cases {
        let (engine, _tmp, repo, worktrees) = engine_with_records(&["shared"]);
        let worktree = &worktrees[0];
        engine
            .session_store
            .conn
            .execute("delete from agent_sessions", [])
            .unwrap();
        left_wrong(&engine, &repo, worktree);
        assert!(!worktree.exists(), "{case}: the worktree is still there");
        assert_eq!(
            state_at(&engine.session_store, worktree).0,
            "present",
            "{case}: the record was not left wrong"
        );

        crate::worktree_manager::hold_records_at_start(
            &engine.paths.sessions_db_path,
            &engine.projects[0],
            &crate::worktree_ops::WorktreeOps::new(),
        );

        let after = state_at(&engine.session_store, worktree);
        if after != state("gone", Some("seen_missing")) {
            still_wrong.push((case, after));
        }
    }
    assert_eq!(still_wrong, Vec::new());
}

/// Writes down a removal of `worktree` by the deleted agent `session_id`, as an agent
/// delete does before git runs.
fn pending_removal(
    store: &SessionStore,
    repo: &std::path::Path,
    worktree: &std::path::Path,
    session_id: &str,
) {
    let mut session = crate::engine::test_support::sample_session(session_id, "p1", "shared");
    let managed = session.workspace.as_managed_mut().unwrap();
    managed.worktree_path = worktree.to_string_lossy().into_owned();
    let managed = managed.clone();
    store
        .insert_pending_worktree_removal(&crate::storage::PendingWorktreeRemoval {
            session_id: session_id.to_string(),
            label: session_id.to_string(),
            project_path: repo.to_string_lossy().into_owned(),
            branches: crate::branch_history::BranchPlan::legacy(&managed, None, Some(false)),
            managed,
            process_sessions: Vec::new(),
            process_snapshot: Vec::new(),
            process_registry: crate::process_sessions::RegistrySnapshot::default(),
        })
        .unwrap();
}

/// Removes `worktree` with git, as a removal does.
fn remove(repo: &std::path::Path, worktree: &std::path::Path) {
    crate::engine::test_support::git(
        repo,
        &["worktree", "remove", "--force", worktree.to_str().unwrap()],
    );
}

/// A look settles a record left being removed by what git lists, only while no pending
/// removal names it and nothing dux runs holds its folder: a removal still to finish, or
/// one running, settles it itself.
#[test]
fn a_look_settles_a_record_left_removing_only_while_nothing_is_to_settle_it() {
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["left", "pending", "running"]);
    let [left, pending, running] = &worktrees[..] else {
        unreachable!()
    };
    let store = &engine.session_store;
    for worktree in [left, running] {
        store
            .worktree_removing(
                &NewWorktreeRecord {
                    project: RecordProject {
                        id: "p1",
                        name: None,
                        path: repo.to_str(),
                    },
                    path: worktree.to_str().unwrap(),
                    path_in_root: None,
                    branch: None,
                    branch_origin: None,
                },
                WorktreeStateReason::WorktreeManager,
            )
            .unwrap();
    }
    pending_removal(store, &repo, pending, "s-pending");
    for worktree in &worktrees {
        remove(&repo, worktree);
    }
    let ops = crate::worktree_ops::WorktreeOps::new();
    let crate::worktree_ops::RemovalClaim::Lead(_lease) = ops.announce_removal(running) else {
        panic!("the removal was not claimed");
    };

    crate::worktree_manager::hold_records_at_start(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &ops,
    );

    assert_eq!(
        state_at(store, left),
        state("removed", Some("worktree_manager"))
    );
    assert_eq!(
        state_at(store, pending),
        state("removing", Some("agent_delete"))
    );
    assert_eq!(
        state_at(store, running),
        state("removing", Some("worktree_manager"))
    );
}

/// The id of the newest record at `path`.
fn record_id_at(store: &SessionStore, path: &std::path::Path) -> i64 {
    store
        .conn
        .query_row(
            "select id from worktree_records where path = ?1 order by id desc limit 1",
            rusqlite::params![path.to_str().unwrap()],
            |row| row.get(0),
        )
        .unwrap()
}

/// Hand the engine every event its workers send until one `matches`.
fn pump_until(
    engine: &mut crate::engine::Engine,
    matches: impl Fn(&crate::worker::WorkerEvent) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(200))
        else {
            continue;
        };
        let hit = matches(&event);
        let _ = engine.process_worker_event(event);
        if hit {
            return;
        }
    }
    panic!("the expected worker event never arrived");
}

/// A working copy deleted by hand, which a look found gone, and recreated keeps its one
/// record: present again, recreated, its count one higher.
#[test]
fn a_recreated_working_copy_keeps_its_record_and_counts_the_recreate() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    crate::worktree_manager::hold_records_at_start(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("gone", Some("seen_missing"))
    );
    engine
        .folder_repo_statuses
        .insert("s-otter".to_string(), crate::git::FolderRepoStatus::Missing);

    engine
        .begin_recreate_working_copy("s-otter", crate::engine::TabsAfterRecreate::Leave)
        .expect("the recreate starts");
    pump_until(&mut engine, |event| {
        matches!(
            event,
            crate::worker::WorkerEvent::WorkingCopyRecreated { outcome: Ok(_), .. }
        )
    });

    assert!(worktree.is_dir());
    let store = &engine.session_store;
    assert_eq!(record_id_at(store, worktree), before);
    assert_eq!(
        state_at(store, worktree),
        state("present", Some("recreated"))
    );
    let recreated: i64 = store
        .conn
        .query_row(
            "select recreated_count from worktree_records where id = ?1",
            rusqlite::params![before],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(recreated, 1);
}

/// Renaming an agent, then its branch with it, adds the new name to its record and the
/// new branch to its worktree's record as the last ones, keeping the first.
#[test]
fn a_renamed_agent_and_branch_follow_on_their_records_and_keep_the_first() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["old-name"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();

    engine
        .rename_agent("s-old-name", "Otter", crate::engine::BranchRename::NameOnly)
        .expect("the agent is renamed");
    engine
        .rename_agent(
            "s-old-name",
            "new-name",
            crate::engine::BranchRename::AlsoTheBranch,
        )
        .expect("the branch rename starts");
    pump_until(&mut engine, |event| {
        matches!(
            event,
            crate::worker::WorkerEvent::BranchRenameCompleted { .. }
        )
    });

    let store = &engine.session_store;
    let names: String = store
        .conn
        .query_row(
            "select names from agent_records where agent_id = 's-old-name'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(names, r#"["s-old-name-title","Otter","new-name"]"#);
    let branches: (String, String) = store
        .conn
        .query_row(
            "select branch_first, branch_last from worktree_records where id = ?1",
            rusqlite::params![record_id_at(store, &worktrees[0])],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(branches, ("old-name".to_string(), "new-name".to_string()));
}
