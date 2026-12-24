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
    // A create records the repository it made each worktree in; a look does the same here.
    look_ended(&engine);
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
/// gone stays gone though git lists it, its folder there.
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
        .note_worktree_gone(back_record, WorktreeStateReason::SeenMissing)
        .unwrap();
    let silenced = crate::folder_wait::silence(far);

    engine.normalize_restored_sessions();
    // One write holds every record of the repository, so the first changed is all of them.
    start_until(&mut engine, byhand, &state("gone", Some("seen_missing")));
    drop(silenced);

    let store = &engine.session_store;
    assert_eq!(state_at(store, far), state("present", None));
    assert_eq!(state_at(store, back), state("gone", Some("seen_missing")));
}

/// Waits for the look at the records of `engine`'s project under way, or one begun now, to end.
fn look_ended(engine: &crate::engine::Engine) {
    let ended = crate::worktree_manager::look_at_records_later(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        engine.worktree_ops(),
        &engine.worker_tx,
    )
    .wait();
    assert!(
        matches!(ended, crate::folder_wait::Late::Answered(())),
        "{ended:?}"
    );
}

/// Waits until the newest record at `path` is `wanted`.
fn until_state(store: &SessionStore, path: &std::path::Path, wanted: &(String, Option<String>)) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while state_at(store, path) != *wanted {
        assert!(
            std::time::Instant::now() < deadline,
            "the record at {} never became {wanted:?}: {:?}",
            path.display(),
            state_at(store, path)
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The worktree manager's listing begins a look at the records once it has answered: a
/// worktree removed by hand is gone after it.
#[test]
fn the_worktree_managers_listing_holds_each_record_against_what_git_lists() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["byhand", "kept"]);
    remove(&repo, &worktrees[0]);

    let project = engine.projects[0].clone();
    engine.spawn_manageable_worktrees_worker(project, None);
    let listed = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the manager's rows");

    assert!(
        matches!(
            listed,
            crate::worker::WorkerEvent::ManageableWorktreesReady { result: Ok(_), .. }
        ),
        "{listed:?}"
    );
    let store = &engine.session_store;
    until_state(store, &worktrees[0], &state("gone", Some("seen_missing")));
    assert_eq!(state_at(store, &worktrees[1]), state("present", None));
}

/// The adopt picker's listing begins a look at the records once it has answered: a worktree
/// removed by hand is gone after it.
#[test]
fn the_adopt_pickers_listing_holds_each_record_against_what_git_lists() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["byhand"]);
    remove(&repo, &worktrees[0]);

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
    until_state(
        &engine.session_store,
        &worktrees[0],
        &state("gone", Some("seen_missing")),
    );
}

/// A listing needs the session database to tell which worktrees dux made: while the database
/// cannot be read, the listing still answers, with every worktree one dux cannot tell who made,
/// because its records went unread.
#[test]
fn a_listing_while_the_database_cannot_be_read_cannot_tell_who_made_a_worktree() {
    use crate::worker::{MakerDoubt, WorktreeMaker};
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["kept"]);
    let db = engine.paths.sessions_db_path.clone();
    let files: Vec<_> = ["", "-wal", "-shm"]
        .iter()
        .map(|end| {
            let mut file = db.clone().into_os_string();
            file.push(end);
            let file = std::path::PathBuf::from(file);
            let aside = tmp.path().join(format!("aside{end}"));
            if file.exists() {
                std::fs::rename(&file, &aside).unwrap();
            }
            (file, aside)
        })
        .collect();
    std::fs::write(&db, "not a database").unwrap();

    let project = engine.projects[0].clone();
    engine.spawn_project_worktrees_worker(project, None);
    let listed = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("the picker's rows");
    for (file, aside) in &files {
        if aside.exists() {
            std::fs::rename(aside, file).unwrap();
        }
    }

    let crate::worker::WorkerEvent::ProjectWorktreesReady {
        result: Ok(entries),
        ..
    } = listed
    else {
        panic!("{listed:?}");
    };
    let kept = entries
        .iter()
        .find(|entry| entry.path == worktrees[0])
        .expect("the worktree is listed");
    assert_eq!(
        kept.made_by,
        WorktreeMaker::Unknown(MakerDoubt::RecordsUnread)
    );
}

/// A look that finds nothing changed writes nothing: another connection sees no commit.
#[test]
fn a_look_that_finds_nothing_changed_writes_nothing() {
    let (engine, _tmp, _repo, _worktrees) = engine_with_records(&["kept"]);
    let ops = crate::worktree_ops::WorktreeOps::new();
    let look = || {
        crate::worktree_manager::look_at_records(
            &engine.paths.sessions_db_path,
            &engine.projects[0],
            &ops,
        );
    };
    look();
    let watcher = SessionStore::open_live(&engine.paths.sessions_db_path).unwrap();
    let version = || -> i64 {
        watcher
            .conn
            .query_row("pragma data_version", [], |row| row.get(0))
            .unwrap()
    };
    let before = version();

    look();
    look();

    assert_eq!(version(), before, "a look that changed nothing wrote");
}

/// dux's worktree deleted by hand and pruned is gone after a look, and the person's own
/// worktree added at its path afterwards is one dux cannot tell who made through any number
/// of looks, listings and a start: a gone record never names a worktree again, the older of
/// two gone records at the path included.
#[test]
fn the_persons_worktree_where_duxs_was_is_never_duxs() {
    use crate::worker::{MakerDoubt, WorktreeMaker};
    for dux_made_it_twice in [false, true] {
        let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["shared"]);
        let worktree = &worktrees[0];
        let delete_by_hand = || {
            std::fs::remove_dir_all(worktree).unwrap();
            crate::engine::test_support::git(&repo, &["worktree", "prune"]);
        };
        delete_by_hand();
        look_ended(&engine);
        assert_eq!(
            state_at(&engine.session_store, worktree),
            state("gone", Some("seen_missing"))
        );
        if dux_made_it_twice {
            crate::test_git::add_dux_worktree(
                &repo,
                "shared-again",
                worktree,
                &engine.paths.sessions_db_path,
                "p1",
            );
            delete_by_hand();
            look_ended(&engine);
        }
        crate::engine::test_support::git(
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

        let maker = |engine: &crate::engine::Engine| {
            let listed = crate::git::list_worktrees(&repo).unwrap();
            crate::project_browser::classify_project_worktrees(
                &engine.projects[0],
                &engine.paths,
                &[],
                &[],
                listed,
            )
            .into_iter()
            .find(|entry| entry.path == *worktree)
            .expect("the person's worktree is listed")
            .made_by
        };
        for _ in 0..3 {
            look_ended(&engine);
            let project = engine.projects[0].clone();
            engine.spawn_manageable_worktrees_worker(project, None);
            engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("the manager's rows");
            look_ended(&engine);
            assert_eq!(
                maker(&engine),
                WorktreeMaker::Unknown(MakerDoubt::MadeHereOnce),
                "made twice: {dux_made_it_twice}"
            );
        }
        engine.normalize_restored_sessions();
        look_ended(&engine);
        assert_eq!(
            maker(&engine),
            WorktreeMaker::Unknown(MakerDoubt::MadeHereOnce),
            "made twice: {dux_made_it_twice}"
        );
        assert!(
            records(&engine.session_store)
                .iter()
                .all(|(_, state)| state == "gone"),
            "{:?}",
            records(&engine.session_store)
        );
    }
}

/// A look changes nothing when git answers for another repository than the project's: its
/// checkout lost its `.git` and git walked up to one around it, or another repository was
/// made at its path.
#[test]
fn a_look_changes_nothing_when_git_answers_for_another_repository() {
    for replaced in [false, true] {
        let (engine, tmp, repo, worktrees) = engine_with_records(&["kept"]);
        look_ended(&engine);
        if replaced {
            std::fs::rename(&repo, tmp.path().join("moved-away")).unwrap();
            assert_eq!(crate::engine::test_support::repo(tmp.path()), repo);
        } else {
            crate::engine::test_support::git(tmp.path(), &["init", "-q"]);
            std::fs::rename(repo.join(".git"), tmp.path().join("its-git")).unwrap();
        }

        look_ended(&engine);

        assert_eq!(
            state_at(&engine.session_store, &worktrees[0]),
            state("present", None),
            "replaced: {replaced}"
        );
    }
}

/// A worktree git lists no more whose folder is still there is gone because it is no longer
/// a worktree, never seen missing.
#[test]
fn a_worktree_git_no_longer_lists_with_its_folder_there_is_no_longer_a_worktree() {
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["unhooked"]);
    std::fs::remove_file(worktrees[0].join(".git")).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);

    look_ended(&engine);

    assert!(worktrees[0].is_dir());
    assert_eq!(
        state_at(&engine.session_store, &worktrees[0]),
        state("gone", Some("no_longer_a_worktree"))
    );
}

/// A worktree git still lists whose folder is gone, as on a disk that is not mounted, stays
/// present: the manager lists it as dux's with its folder gone, offers no branch choice, and
/// only unregisters it, its branch kept though the removal asked for the branch too.
#[test]
fn a_worktree_git_still_lists_without_its_folder_stays_present_and_removable() {
    use crate::worktree_manager::{
        BranchRemoval, DirtyState, ManagerMaker, RemovalAsked, RemovalOutcome,
    };
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["unmounted"]);
    let worktree = &worktrees[0];
    std::fs::remove_dir_all(worktree).unwrap();

    look_ended(&engine);

    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("present", None)
    );
    let ops = crate::worktree_ops::WorktreeOps::new();
    let rows = crate::worktree_manager::list_manageable_worktrees(
        &engine.projects[0],
        &engine.paths,
        &[],
        &ops,
    )
    .unwrap();
    let row = rows
        .iter()
        .find(|row| row.path == *worktree)
        .unwrap_or_else(|| panic!("listed: {rows:?}"));
    assert_eq!(row.maker, ManagerMaker::Dux);
    assert_eq!(row.dirty, DirtyState::NoFolder);
    assert!(row.is_removable(), "{row:?}");
    assert!(!row.offers_branch_delete(), "{row:?}");
    let removed = crate::worktree_manager::remove_managed_worktree(
        &engine.projects[0],
        &engine.paths,
        &[],
        worktree,
        RemovalAsked::Duxs(BranchRemoval::Delete),
    )
    .unwrap();
    assert!(
        matches!(removed, RemovalOutcome::Removed { branch: None, .. }),
        "{removed:?}"
    );
    assert!(crate::git::branch_exists(&repo, "unmounted").is_some());
    assert!(
        crate::git::list_worktrees(&repo)
            .unwrap()
            .iter()
            .all(|listed| listed.path != *worktree)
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
    let common = crate::git::work_tree_identity(worktree).unwrap().1;
    store
        .worktree_record_made(
            claim,
            worktree.to_str().unwrap(),
            None,
            crate::leftover_folders::folder_identity(&common).unwrap(),
        )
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

        crate::worktree_manager::look_at_records(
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

/// A record a removal left being removed is a start's to settle, by a look at its folder: a
/// look at the records against what git lists leaves it, so the two never both settle it.
#[test]
fn only_a_start_settles_a_record_left_removing() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["left"]);
    let left = &worktrees[0];
    engine
        .session_store
        .worktree_removing(
            &NewWorktreeRecord {
                project: RecordProject {
                    id: "p1",
                    name: None,
                    path: repo.to_str(),
                },
                path: left.to_str().unwrap(),
                path_in_root: None,
                branch: None,
                branch_origin: None,
            },
            WorktreeStateReason::WorktreeManager,
        )
        .unwrap();
    remove(&repo, left);

    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );
    assert_eq!(
        state_at(&engine.session_store, left),
        state("removing", Some("worktree_manager"))
    );

    engine.normalize_restored_sessions();
    start_until(
        &mut engine,
        left,
        &state("removed", Some("worktree_manager")),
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

/// Tells the engine a look found the folder of agent `session_id` missing, as a probe does.
fn found_missing(engine: &mut crate::engine::Engine, session_id: &str) {
    let _ = engine.process_worker_event(crate::worker::WorkerEvent::FolderRepoStatusReady {
        session_id: session_id.to_string(),
        status: crate::git::FolderRepoStatus::Missing,
        looked: std::time::Instant::now(),
        probe: None,
    });
}

/// Recreates the working copy of agent `session_id` at `worktree`, offered as the folder is
/// missing, and checks it is back on record `before`: present again, recreated, its count one
/// higher, with the recreated folder's identity.
fn recreated_on_its_record(
    engine: &mut crate::engine::Engine,
    session_id: &str,
    worktree: &std::path::Path,
    before: i64,
) {
    found_missing(engine, session_id);
    assert!(
        engine.recreate_working_copy_inputs(session_id).is_some(),
        "the recreate is offered"
    );
    engine
        .begin_recreate_working_copy(session_id, crate::engine::TabsAfterRecreate::Leave)
        .expect("the recreate starts");
    pump_until(engine, |event| {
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
    let recorded = store
        .conn
        .query_row(
            "select dev, ino, birth_ns from worktree_records where id = ?1",
            rusqlite::params![before],
            |row| identity_in(row, 0),
        )
        .unwrap();
    assert_eq!(
        recorded,
        crate::leftover_folders::folder_identity(worktree).unwrap(),
        "the record holds the recreated folder's identity"
    );
}

/// A working copy deleted by hand and recreated before any look found it gone keeps its one
/// record: present again, recreated, its count one higher, with the recreated folder's identity.
#[test]
fn a_recreated_working_copy_keeps_its_record_and_counts_the_recreate() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);

    recreated_on_its_record(&mut engine, "s-otter", worktree, before);
}

/// A terminal opens in a recreated working copy at once, before the probe the recreate asks
/// for has answered: the recreate's own success says the folder is there.
#[test]
fn a_terminal_opens_right_after_a_recreate_before_its_probe_answers() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);

    // Nothing pumps the worker events after the recreate's own, so the probe's answer waits.
    recreated_on_its_record(&mut engine, "s-otter", worktree, before);

    assert_eq!(a_terminal_opens_for(&mut engine, "s-otter"), Ok(()));
}

/// A working copy deleted by hand and pruned, which a start then found gone, is recreated on
/// its one record.
#[test]
fn a_working_copy_a_start_found_deleted_and_pruned_is_recreated() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    engine.normalize_restored_sessions();
    start_until(&mut engine, worktree, &state("gone", Some("seen_missing")));
    engine.sessions = engine.session_store.load_sessions().unwrap();

    recreated_on_its_record(&mut engine, "s-otter", worktree, before);
}

/// A working copy deleted by hand without a prune, which git still registers on the agent's
/// branch, is recreated on its one record after the worktree manager's listing looked at it.
#[test]
fn a_working_copy_deleted_without_a_prune_is_recreated() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();
    look_ended(&engine);

    recreated_on_its_record(&mut engine, "s-otter", worktree, before);
}

/// An agent whose worktree a look found replaced by the person's, whose folder then went too,
/// is offered no recreate, and one asked for anyway refuses with a sentence and leaves the
/// person's branch.
#[test]
fn a_working_copy_whose_worktree_was_replaced_is_not_recreated() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["swapped"]);
    let worktree = &worktrees[0];
    record_folder_identity(&engine.session_store, worktree);
    look_ended(&engine);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    crate::engine::test_support::git(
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
    look_ended(&engine);
    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("gone", Some("replaced"))
    );
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    // A start's branch-sync plan learns from the records what the looks found.
    engine.update_branch_sync_sessions();

    found_missing(&mut engine, "s-swapped");

    assert!(engine.worktree_replaced("s-swapped"));
    assert!(engine.recreate_working_copy_inputs("s-swapped").is_none());
    let refused = engine
        .begin_recreate_working_copy("s-swapped", crate::engine::TabsAfterRecreate::Leave)
        .expect_err("the recreate refuses");
    assert!(
        format!("{refused:#}").contains("cannot confirm is the one it made"),
        "{refused:#}"
    );
    assert!(!worktree.exists());
    assert!(crate::git::branch_exists(&repo, "mine").is_some());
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

/// Records the identity of the folder at `path` on its newest record, as a create does.
fn record_folder_identity(store: &SessionStore, path: &std::path::Path) {
    let identity = crate::leftover_folders::folder_identity(path)
        .unwrap()
        .expect("a folder");
    store
        .conn
        .execute(
            "update worktree_records set dev = ?2, ino = ?3, birth_ns = ?4 where id = ?1",
            rusqlite::params![
                record_id_at(store, path),
                identity.dev.cast_signed(),
                identity.ino.cast_signed(),
                identity.birth_ns
            ],
        )
        .unwrap();
}

/// Makes a worktree on a new `branch` at `path` as a create does: its record claimed first,
/// then made by git, then marked made with its folder's and its repository's identities.
fn create_as_dux(
    store: &SessionStore,
    repo: &std::path::Path,
    path: &std::path::Path,
    branch: &str,
) {
    let claim = store
        .claim_worktree_record(&NewWorktreeRecord {
            project: RecordProject {
                id: "p1",
                name: None,
                path: repo.to_str(),
            },
            path: path.to_str().unwrap(),
            path_in_root: None,
            branch: Some(branch),
            branch_origin: Some(WorktreeBranchOrigin::Created),
        })
        .unwrap();
    crate::engine::test_support::git(
        repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            path.to_str().unwrap(),
        ],
    );
    let common = crate::git::work_tree_identity(path).unwrap().1;
    store
        .worktree_record_made(
            claim,
            path.to_str().unwrap(),
            crate::leftover_folders::folder_identity(path).unwrap(),
            crate::leftover_folders::folder_identity(&common).unwrap(),
        )
        .unwrap();
}

/// dux's worktree removed by hand and the person's own added at its path with no listing
/// between is gone, replaced, after the next look; once the person's folder is deleted too,
/// unpruned, the manager never lists it as dux's and no removal deletes the person's branch.
#[test]
fn a_worktree_the_person_put_where_duxs_was_is_replaced_after_a_look() {
    use crate::worktree_manager::{BranchRemoval, ManagerMaker, RemovalAsked};
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["swapped"]);
    let worktree = &worktrees[0];
    record_folder_identity(&engine.session_store, worktree);
    look_ended(&engine);
    std::fs::remove_dir_all(worktree).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "prune"]);
    crate::engine::test_support::git(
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

    look_ended(&engine);

    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("gone", Some("replaced"))
    );
    std::fs::remove_dir_all(worktree).unwrap();
    look_ended(&engine);
    let ops = crate::worktree_ops::WorktreeOps::new();
    let rows = crate::worktree_manager::list_manageable_worktrees(
        &engine.projects[0],
        &engine.paths,
        &[],
        &ops,
    )
    .unwrap();
    let row = rows
        .iter()
        .find(|row| row.path == *worktree)
        .unwrap_or_else(|| panic!("listed: {rows:?}"));
    assert_ne!(row.maker, ManagerMaker::Dux, "{row:?}");
    for asked in [
        RemovalAsked::Duxs(BranchRemoval::Delete),
        RemovalAsked::MakerUnknown,
    ] {
        let _ = crate::worktree_manager::remove_managed_worktree(
            &engine.projects[0],
            &engine.paths,
            &[],
            worktree,
            asked,
        );
        assert!(
            crate::git::branch_exists(&repo, "mine").is_some(),
            "{asked:?} deleted the person's branch"
        );
    }
}

/// A create that lands between a look's read of the records and git's listing is left
/// present: the look holds only the records it read before it asked git.
#[test]
fn a_create_that_lands_while_a_look_lists_stays_present() {
    let (engine, tmp, repo, _worktrees) = engine_with_records(&["kept"]);
    look_ended(&engine);
    let new = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("worktrees/p1-name/new");
    let (db, at_repo, at_new) = (
        engine.paths.sessions_db_path.clone(),
        repo.clone(),
        new.clone(),
    );
    crate::worktree_manager::BETWEEN_READ_AND_LISTING
        .lock()
        .unwrap()
        .push((
            engine.projects[0].path.clone(),
            Box::new(move || {
                let store = SessionStore::open_live(&db).unwrap();
                create_as_dux(&store, &at_repo, &at_new, "new");
            }),
        ));

    crate::worktree_manager::look_at_records(
        &engine.paths.sessions_db_path,
        &engine.projects[0],
        &crate::worktree_ops::WorktreeOps::new(),
    );

    assert_eq!(
        state_at(&engine.session_store, &new),
        state("present", None)
    );
}

/// A record no look has found listed, and no create made, is not marked gone by a look at a
/// repository made where the project's checkout was: nothing shows it was ever this one's.
#[test]
fn a_record_never_found_listed_is_not_gone_by_a_look_at_a_replaced_repository() {
    let (engine, tmp, repo, _worktrees) = engine_with_records(&[]);
    let made = tmp.path().join("worktrees/p1-name/kept");
    crate::engine::test_support::git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "kept",
            made.to_str().unwrap(),
        ],
    );
    let made = made.canonicalize().unwrap();
    crate::test_git::record_dux_worktree(&engine.paths.sessions_db_path, "p1", &made, Some("kept"));
    std::fs::rename(&repo, tmp.path().join("moved-away")).unwrap();
    assert_eq!(crate::engine::test_support::repo(tmp.path()), repo);

    look_ended(&engine);

    assert_eq!(
        state_at(&engine.session_store, &made),
        state("present", None)
    );
}

/// At a start, a record a removal left being removed whose folder is there is present again
/// only while the folder is the one recorded; the person's folder at its path ends it gone.
#[test]
fn a_start_settles_a_record_left_removing_by_its_folder_identity() {
    for swapped in [false, true] {
        let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["left"]);
        let left = &worktrees[0];
        record_folder_identity(&engine.session_store, left);
        engine
            .session_store
            .worktree_removing(
                &NewWorktreeRecord {
                    project: RecordProject {
                        id: "p1",
                        name: None,
                        path: repo.to_str(),
                    },
                    path: left.to_str().unwrap(),
                    path_in_root: None,
                    branch: None,
                    branch_origin: None,
                },
                WorktreeStateReason::WorktreeManager,
            )
            .unwrap();
        if swapped {
            remove(&repo, left);
            crate::engine::test_support::git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    "mine",
                    left.to_str().unwrap(),
                ],
            );
        }

        engine.normalize_restored_sessions();

        let wanted = if swapped {
            state("gone", Some("replaced"))
        } else {
            state("present", Some("not_removed"))
        };
        start_until(&mut engine, left, &wanted);
    }
}

/// At a start, a record a removal left being removed whose path holds a file, not a folder,
/// is gone: whatever is there is not the worktree dux made.
#[test]
fn a_start_settles_a_record_left_removing_whose_path_holds_a_file_gone() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["left"]);
    let left = &worktrees[0];
    record_folder_identity(&engine.session_store, left);
    engine
        .session_store
        .worktree_removing(
            &NewWorktreeRecord {
                project: RecordProject {
                    id: "p1",
                    name: None,
                    path: repo.to_str(),
                },
                path: left.to_str().unwrap(),
                path_in_root: None,
                branch: None,
                branch_origin: None,
            },
            WorktreeStateReason::WorktreeManager,
        )
        .unwrap();
    remove(&repo, left);
    std::fs::write(left, "a file the person put there").unwrap();

    engine.normalize_restored_sessions();

    start_until(&mut engine, left, &state("gone", Some("replaced")));
}

/// One pass of the branch sync over an agent whose worktree the person removed by hand and
/// replaced with their own at the same path, on a branch of their own, marks the worktree's
/// record gone, replaced, and leaves the agent on dux's branch; its delete dialog then offers
/// no box for the person's branch.
#[test]
fn the_branch_sync_sees_the_persons_worktree_put_where_an_agents_was() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    remove(&repo, worktree);
    crate::engine::test_support::git(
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
    crate::engine::test_support::git(worktree, &["checkout", "-q", "-b", "mine-too"]);
    crate::engine::test_support::git(worktree, &["checkout", "-q", "mine"]);
    let (worker_tx, worker_rx) = std::sync::mpsc::channel();
    engine.worker_tx = worker_tx;
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();

    engine.spawn_branch_sync_worker();
    let pass = loop {
        let event = worker_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("a branch-sync pass");
        if matches!(event, crate::worker::WorkerEvent::BranchSyncReady(_)) {
            break event;
        }
    };
    engine.process_worker_event(pass);
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("gone", Some("replaced"))
    );
    let on = |session: &crate::model::AgentSession| session.branch_name().map(str::to_string);
    assert_eq!(on(&engine.sessions[0]).as_deref(), Some("agent"));
    assert_eq!(
        on(&engine.session_store.load_sessions().unwrap()[0]).as_deref(),
        Some("agent")
    );
    let inputs = engine
        .branch_delete_inputs("s-agent")
        .expect("the delete dialog's inputs");
    let offer = crate::branch_history::delete_branch_offer(&inputs);
    let offered: Vec<&str> = offer
        .current
        .iter()
        .chain(&offer.others)
        .map(|branch| branch.name.as_str())
        .collect();
    assert!(
        !offered.contains(&"mine") && !offered.contains(&"mine-too"),
        "{offered:?}"
    );
}

/// Moves the folder of `worktree` aside, out of git's reach, and prunes it, so a recreate
/// makes a folder of another inode where it was.
fn moved_aside(repo: &std::path::Path, worktree: &std::path::Path) {
    let aside = worktree.with_file_name("moved-aside");
    std::fs::rename(worktree, &aside).unwrap();
    crate::engine::test_support::git(repo, &["worktree", "prune"]);
}

/// A branch-sync pass that took its plan before a recreate and looked at the folder after it
/// compares the recreated folder with the identity recorded before: the record, which holds
/// the recreated folder's identity by then, is left present, and the agent stays in reach.
#[test]
fn a_branch_sync_pass_begun_before_a_recreate_does_not_mark_the_recreated_worktree_replaced() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["fresh"]);
    let worktree = worktrees[0].clone();
    record_folder_identity(&engine.session_store, &worktree);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, &worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    let (took_tx, took_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    crate::engine::branch_sync_hooks::before_look(
        &worktree,
        Box::new(move || {
            took_tx.send(()).unwrap();
            go_rx.recv().unwrap();
        }),
    );
    engine.spawn_branch_sync_worker();
    took_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a pass took its plan");

    moved_aside(&repo, &worktree);
    recreated_on_its_record(&mut engine, "s-fresh", &worktree, before);
    // Let go once the probe the recreate asks for has answered, so the pass's look at the
    // folder is the newest.
    pump_until(&mut engine, |event| {
        matches!(
            event,
            crate::worker::WorkerEvent::FolderRepoStatusReady { probe: Some(_), .. }
        )
    });
    go_tx.send(()).unwrap();
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::BranchSyncReady(_))
    });
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("present", Some("recreated"))
    );
    assert_eq!(a_terminal_opens_for(&mut engine, "s-fresh"), Ok(()));
}

/// A branch-sync pass begun before a recreate, whose write matches no record because the
/// record holds the recreated folder by then, says nothing of programs left running in a
/// folder dux cannot confirm, though a terminal of the agent runs there.
#[test]
fn a_pass_whose_write_matched_no_record_says_nothing_of_programs_left_running() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["fresh"]);
    let worktree = worktrees[0].clone();
    record_folder_identity(&engine.session_store, &worktree);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let before = record_id_at(&engine.session_store, &worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    let (took_tx, took_rx) = std::sync::mpsc::channel();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    crate::engine::branch_sync_hooks::before_look(
        &worktree,
        Box::new(move || {
            took_tx.send(()).unwrap();
            go_rx.recv().unwrap();
        }),
    );
    engine.spawn_branch_sync_worker();
    took_rx
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("a pass took its plan");
    moved_aside(&repo, &worktree);
    recreated_on_its_record(&mut engine, "s-fresh", &worktree, before);
    // Let go once the probe the recreate asks for has answered, so the pass's look at the
    // folder is the newest.
    pump_until(&mut engine, |event| {
        matches!(
            event,
            crate::worker::WorkerEvent::FolderRepoStatusReady { probe: Some(_), .. }
        )
    });
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    engine
        .create_companion_terminal("s-fresh", 24, 80)
        .expect("a terminal runs in the recreated worktree");

    go_tx.send(()).unwrap();
    let mut said = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut passed = false;
    loop {
        let Ok(event) = engine
            .worker_rx
            .recv_timeout(std::time::Duration::from_millis(500))
        else {
            if passed {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no pass came back");
            continue;
        };
        passed |= matches!(event, crate::worker::WorkerEvent::BranchSyncReady(_));
        if let crate::worker::WorkerEvent::PollerStatus(status) = &event {
            said.push(status.message.clone());
        }
        let _ = engine.process_worker_event(event);
    }
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("present", Some("recreated"))
    );
    assert!(
        !said
            .iter()
            .any(|sentence| sentence.contains("cannot confirm is the one it made")),
        "{said:?}"
    );
}

/// A look that read a record before a recreate and found the recreated folder at its path
/// leaves the record present: it compared the folder with the identity recorded before.
#[test]
fn a_look_that_read_a_record_before_a_recreate_does_not_mark_it_replaced() {
    let (engine, _tmp, repo, worktrees) = engine_with_records(&["fresh"]);
    let worktree = &worktrees[0];
    record_folder_identity(&engine.session_store, worktree);
    let store = &engine.session_store;
    let read = store
        .worktree_records_to_hold(repo.to_str().unwrap(), "p1")
        .unwrap();
    let repository = crate::leftover_folders::folder_identity(
        &crate::git::work_tree_identity(worktree).unwrap().1,
    )
    .unwrap()
    .unwrap();
    moved_aside(&repo, worktree);
    crate::engine::test_support::git(
        &repo,
        &["worktree", "add", "-q", worktree.to_str().unwrap(), "fresh"],
    );
    store
        .worktree_record_recreated(
            WorktreeRecordId(record_id_at(store, worktree)),
            crate::leftover_folders::folder_identity(worktree).unwrap(),
        )
        .unwrap();

    let seen: Vec<_> = read
        .into_iter()
        .map(|record| (record, GitListing::Replaced))
        .collect();
    store.hold_worktree_records(&seen, repository).unwrap();

    assert_eq!(
        state_at(store, worktree),
        state("present", Some("recreated"))
    );
}

/// A removal an earlier run accepted and a start finishes, of a worktree whose folder is gone
/// while git still registers it, removes nothing and settles its record present, as a live
/// delete does, never removed by dux.
#[test]
fn a_resumed_removal_of_a_worktree_git_still_registers_leaves_its_record_present() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["gone"]);
    let worktree = &worktrees[0];
    engine
        .session_store
        .conn
        .execute("delete from agent_sessions", [])
        .unwrap();
    pending_removal(&engine.session_store, &repo, worktree, "s-gone");
    std::fs::remove_dir_all(worktree).unwrap();

    engine.resume_pending_worktree_removals();
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::StatusOpCompleted { .. })
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while state_at(&engine.session_store, worktree).0 == "removing" {
        assert!(
            std::time::Instant::now() < deadline,
            "the record never settled"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        crate::git::list_worktrees(&repo)
            .unwrap()
            .iter()
            .any(|listed| listed.path == *worktree),
        "git still registers the worktree"
    );
    assert_eq!(
        state_at(&engine.session_store, worktree),
        state("present", Some("not_removed"))
    );
}

/// A working copy deleted without a prune, on a branch dux cannot show it created for the
/// agent, is recreated over git's registration of it, which the agent's live record says is
/// its own worktree on that branch.
#[test]
fn a_working_copy_on_a_branch_dux_cannot_prove_is_recreated_over_its_recorded_registration() {
    let (mut engine, _tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    engine.sessions = engine.session_store.load_sessions().unwrap();
    engine.sessions[0]
        .workspace
        .as_managed_mut()
        .unwrap()
        .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
    let identity = crate::branch_history::branch_creation_entry(&repo, "otter")
        .unwrap()
        .expect("the branch's creation entry");
    engine
        .session_store
        .record_branches_seen(
            "s-otter",
            &[crate::branch_history::SeenBranch {
                name: "otter".to_string(),
                identity: Some(identity.clone()),
                tip: None,
            }],
        )
        .unwrap();
    engine
        .session_store
        .fill_birth_identity("s-otter", "otter", &identity)
        .unwrap();
    let before = record_id_at(&engine.session_store, worktree);
    std::fs::remove_dir_all(worktree).unwrap();

    recreated_on_its_record(&mut engine, "s-otter", worktree, before);
}

/// Waits until a branch-sync pass of `engine`'s running loop has looked at `worktree` once
/// more after now and the pass before it has ended, handing the engine what its workers send.
fn next_pass_over(engine: &mut crate::engine::Engine, worktree: &std::path::Path) {
    next_pass_said(engine, worktree);
}

/// [`next_pass_over`], answering each status the workers sent meanwhile: its sentence and
/// whether it stays until dismissed.
fn next_pass_said(
    engine: &mut crate::engine::Engine,
    worktree: &std::path::Path,
) -> Vec<(String, bool)> {
    let mut said = Vec::new();
    let mut hand = |engine: &mut crate::engine::Engine, event: crate::worker::WorkerEvent| {
        if let crate::worker::WorkerEvent::PollerStatus(status) = &event {
            said.push((status.message.clone(), status.sticky));
        }
        let _ = engine.process_worker_event(event);
    };
    for _ in 0..2 {
        let (looked_tx, looked_rx) = std::sync::mpsc::channel();
        crate::engine::branch_sync_hooks::before_look(
            worktree,
            Box::new(move || {
                let _ = looked_tx.send(());
            }),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while looked_rx.try_recv().is_err() {
            assert!(std::time::Instant::now() < deadline, "no pass looked");
            if let Ok(event) = engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_millis(20))
            {
                hand(engine, event);
            }
        }
    }
    while let Ok(event) = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_millis(200))
    {
        hand(engine, event);
    }
    said
}

/// Puts a folder of its own, with a file in it, at `worktree`, as a person's copy is.
fn another_folder_at(worktree: &std::path::Path) {
    std::fs::create_dir(worktree).unwrap();
    std::fs::write(worktree.join("theirs.txt"), "the person's\n").unwrap();
}

/// Whether a terminal opens for agent `s-agent`, as a write in its folder is let through;
/// one that opens is closed again.
fn a_terminal_opens(engine: &mut crate::engine::Engine) -> Result<(), String> {
    a_terminal_opens_for(engine, "s-agent")
}

/// Whether a terminal opens for agent `session_id`, as a write in its folder is let through;
/// one that opens is closed again.
fn a_terminal_opens_for(
    engine: &mut crate::engine::Engine,
    session_id: &str,
) -> Result<(), String> {
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let (terminal, _) = engine
        .create_companion_terminal(session_id, 24, 80)
        .map_err(|err| format!("{err:#}"))?;
    engine.companion_terminals.remove(&terminal);
    Ok(())
}

/// A start that cannot read one agent's worktree record leaves that agent alone, saying why
/// and that dux reads the record again by itself, while the other agent works; once the record
/// reads, the next branch-sync pass puts the agent back in reach.
#[test]
fn one_agent_whose_record_cannot_be_read_is_out_of_reach_alone_until_it_reads() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["unread", "other"]);
    let unreadable = record_id_at(&engine.session_store, &worktrees[0]);
    engine
        .session_store
        .conn
        .execute(
            "update worktree_records set dev = 'not a number' where id = ?1",
            rusqlite::params![unreadable],
        )
        .unwrap();
    engine.sessions = engine.session_store.load_sessions().unwrap();

    engine.normalize_restored_sessions();
    let unread = a_terminal_opens_for(&mut engine, "s-unread");
    let other = a_terminal_opens_for(&mut engine, "s-other");

    engine
        .session_store
        .conn
        .execute(
            "update worktree_records set dev = null where id = ?1",
            rusqlite::params![unreadable],
        )
        .unwrap();
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.spawn_branch_sync_worker();
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::BranchSyncReady(_))
    });
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    let unread = unread.expect_err("the agent whose record cannot be read is out of reach");
    assert!(
        unread.contains("could not read its record of this agent's worktree")
            && unread.contains("it reads it again at the next branch check and at the next start")
            && !unread.contains("restart"),
        "{unread}"
    );
    assert_eq!(other, Ok(()));
    assert_eq!(a_terminal_opens_for(&mut engine, "s-unread"), Ok(()));
}

/// Two agents in the one worktree dux made: once a branch-sync pass found another folder at
/// its path, neither is in reach, and once the folder dux made is back, both are again.
#[test]
fn every_agent_of_a_worktree_dux_made_is_in_reach_again_when_it_is_back() {
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    let mut twin = engine.session_store.load_sessions().unwrap()[0].clone();
    twin.id = "s-twin".to_string();
    twin.slot_tab_id = "s-twin-tab".to_string();
    engine.session_store.create_session(&twin).unwrap();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    assert_eq!(engine.sessions.len(), 2);
    let aside = tmp.path().join("aside");
    std::fs::rename(&worktree, &aside).unwrap();
    another_folder_at(&worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    engine.spawn_branch_sync_worker();
    next_pass_over(&mut engine, &worktree);
    let replaced = [
        a_terminal_opens_for(&mut engine, "s-agent"),
        a_terminal_opens_for(&mut engine, "s-twin"),
    ];

    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::rename(&aside, &worktree).unwrap();
    next_pass_over(&mut engine, &worktree);
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert!(replaced.iter().all(Result::is_err), "{replaced:?}");
    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("present", Some("returned"))
    );
    assert_eq!(a_terminal_opens_for(&mut engine, "s-agent"), Ok(()));
    assert_eq!(a_terminal_opens_for(&mut engine, "s-twin"), Ok(()));
}

/// The folder dux made, moved aside while another stood at its path and moved back, is dux's
/// again after the next branch-sync pass, and dux works in it; another folder moved in instead
/// never is.
#[test]
fn the_worktree_dux_made_moved_back_after_a_pass_found_it_replaced_is_in_reach_again() {
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let aside = tmp.path().join("aside");
    std::fs::rename(&worktree, &aside).unwrap();
    another_folder_at(&worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    engine.spawn_branch_sync_worker();
    next_pass_over(&mut engine, &worktree);
    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("gone", Some("replaced"))
    );
    assert!(a_terminal_opens(&mut engine).is_err());

    std::fs::remove_dir_all(&worktree).unwrap();
    another_folder_at(&worktree);
    next_pass_over(&mut engine, &worktree);
    let other = a_terminal_opens(&mut engine);
    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::rename(&aside, &worktree).unwrap();
    next_pass_over(&mut engine, &worktree);
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert!(other.is_err(), "another folder moved in is not dux's");
    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("present", Some("returned"))
    );
    assert_eq!(a_terminal_opens(&mut engine), Ok(()));
}

/// A look at the records tells the engine an agent's worktree it found replaced, and found
/// back once the folder dux made is at its path again, so dux leaves the folder alone and then
/// works in it again.
#[test]
fn a_look_tells_the_engine_a_worktree_it_found_replaced_and_back() {
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let aside = tmp.path().join("aside");
    std::fs::rename(&worktree, &aside).unwrap();
    another_folder_at(&worktree);

    look_ended(&engine);
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::WorktreeVerdicts(_))
    });
    let replaced = a_terminal_opens(&mut engine);
    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::rename(&aside, &worktree).unwrap();
    look_ended(&engine);
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::WorktreeVerdicts(_))
    });

    assert!(
        replaced
            .as_ref()
            .is_err_and(|said| said.contains("cannot confirm the folder at")),
        "{replaced:?}"
    );
    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("present", Some("returned"))
    );
    assert_eq!(a_terminal_opens(&mut engine), Ok(()));
}

/// An agent whose worktree path is written through a link to the folder dux's record names is
/// the record's: its working copy, deleted without a prune on a branch dux cannot show it
/// created, is recreated over git's registration, which the record says is its own.
#[test]
fn a_working_copy_written_through_a_link_is_recreated_over_its_recorded_registration() {
    let (mut engine, tmp, repo, worktrees) = engine_with_records(&["otter"]);
    let worktree = &worktrees[0];
    let link = tmp.path().join("linked");
    std::os::unix::fs::symlink(worktree.parent().unwrap(), &link).unwrap();
    let through_link = link.join("otter");
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let managed = engine.sessions[0].workspace.as_managed_mut().unwrap();
    managed.branch_provenance = crate::model::BranchProvenance::AttachedExisting;
    managed.worktree_path = through_link.to_string_lossy().into_owned();
    let identity = crate::branch_history::branch_creation_entry(&repo, "otter")
        .unwrap()
        .expect("the branch's creation entry");
    engine
        .session_store
        .record_branches_seen(
            "s-otter",
            &[crate::branch_history::SeenBranch {
                name: "otter".to_string(),
                identity: Some(identity.clone()),
                tip: None,
            }],
        )
        .unwrap();
    engine
        .session_store
        .fill_birth_identity("s-otter", "otter", &identity)
        .unwrap();
    std::fs::remove_dir_all(worktree).unwrap();
    // dux learns where the link leads as it looks at the agent's folder.
    let _ = crate::folder_wait::look(&through_link).wait();

    let owner = engine.recreate_owner("s-otter").expect("a managed agent");

    assert!(owner.recorded.is_some(), "{owner:?}");
    crate::working_copy::recreate_working_copy(&repo, &through_link, "otter", "main", &owner)
        .expect("the working copy is put back over its own registration");
    assert!(worktree.exists());
}

/// Marks the record of `worktree` gone, replaced, behind the engine's back, as a look in
/// another run or one whose verdict never reached the engine did.
fn replaced_in_the_records(store: &SessionStore, worktree: &std::path::Path) {
    let identity = crate::leftover_folders::folder_identity(worktree)
        .unwrap()
        .expect("a folder");
    store
        .conn
        .execute(
            "update worktree_records set state = 'gone', state_reason = 'replaced' where id = ?1",
            rusqlite::params![record_id_at(store, worktree)],
        )
        .unwrap();
    store
        .conn
        .execute(
            "update worktree_records set dev = ?2, ino = ?3, birth_ns = ?4 where id = ?1",
            rusqlite::params![
                record_id_at(store, worktree),
                identity.dev.cast_signed(),
                identity.ino.cast_signed(),
                identity.birth_ns
            ],
        )
        .unwrap();
}

/// A record that says an agent's worktree was replaced, which the engine's memory does not
/// know, is learned at the next branch-sync plan: dux leaves the folder alone from then on.
#[test]
fn a_branch_sync_plan_learns_a_replaced_worktree_the_engine_did_not_know() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    replaced_in_the_records(&engine.session_store, &worktrees[0]);

    engine.update_branch_sync_sessions();

    let said = a_terminal_opens(&mut engine);
    assert!(
        said.as_ref()
            .is_err_and(|said| said.contains("cannot confirm the folder at")),
        "{said:?}"
    );
}

/// A record that says an agent's worktree is present while the engine's memory says it was
/// replaced is learned at the next branch-sync plan: dux works in the folder again.
#[test]
fn a_branch_sync_plan_forgets_a_replaced_worktree_the_records_say_is_present() {
    let (mut engine, _tmp, _repo, _worktrees) = engine_with_records(&["agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    engine.replaced_worktrees.insert("s-agent".to_string());
    assert!(a_terminal_opens(&mut engine).is_err());

    engine.update_branch_sync_sessions();

    assert_eq!(a_terminal_opens(&mut engine), Ok(()));
}

/// A branch-sync plan that cannot read the records says so once in dux.log however often it is
/// rebuilt, and leaves each agent in a working copy dux made out of reach, each refusal saying
/// why, until a plan reads them.
#[test]
fn a_plan_that_cannot_read_the_records_leaves_each_managed_agent_out_of_reach_until_one_can() {
    let (mut engine, _tmp, _repo, _worktrees) = engine_with_records(&["agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let _reads = engine.session_store.refuse_every_read_for_tests();

    let ((), logged) = crate::logger::capture_for_test(|| {
        engine.update_branch_sync_sessions();
        engine.update_branch_sync_sessions();
    });
    let refused = [a_terminal_opens(&mut engine), a_terminal_opens(&mut engine)];
    engine.session_store.conn.flush_prepared_statement_cache();
    engine
        .session_store
        .conn
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
    engine.update_branch_sync_sessions();

    let about = logged
        .iter()
        .filter(|line| line.contains("could not read the record"))
        .count();
    assert_eq!(about, 1, "{logged:?}");
    for said in &refused {
        assert!(
            said.as_ref()
                .is_err_and(|said| said.contains("could not read its record of this agent")),
            "{said:?}"
        );
    }
    assert_eq!(a_terminal_opens(&mut engine), Ok(()));
}

/// Once a branch-sync pass finds a folder other than the one dux made at an agent's worktree
/// while a terminal of the agent runs there, dux leaves the terminal running and tells the
/// person once, in a status that stays, that programs already running there keep running and
/// that it starts nothing new there; a later plan says nothing more.
#[test]
fn a_replaced_worktree_with_a_terminal_running_there_is_said_once_and_the_terminal_runs_on() {
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    let (terminal, _) = engine
        .create_companion_terminal("s-agent", 24, 80)
        .expect("a terminal in the agent's worktree");
    std::fs::rename(&worktree, tmp.path().join("aside")).unwrap();
    another_folder_at(&worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    engine.spawn_branch_sync_worker();

    let first = next_pass_said(&mut engine, &worktree);
    engine.update_branch_sync_sessions();
    let later = next_pass_said(&mut engine, &worktree);
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    let told: Vec<_> = first
        .iter()
        .chain(&later)
        .filter(|(said, _)| said.contains("keep running"))
        .collect();
    assert_eq!(told.len(), 1, "{first:?} {later:?}");
    let (said, sticky) = told[0];
    assert!(*sticky, "{said}");
    assert!(said.contains("s-agent-title"), "{said}");
    assert!(said.contains("start nothing new"), "{said}");
    let running = engine
        .companion_terminals
        .get(&terminal)
        .expect("the terminal is still there");
    assert!(running.client.is_live(), "the terminal was stopped");
}

/// The refusal for an agent whose record could not be read says when dux reads it again: at
/// the next branch check and the next start, or, with branch checks turned off, at the next
/// start or the next change to the agents list.
#[test]
fn the_refusal_for_an_unread_record_says_when_dux_reads_it_again() {
    let mut said = Vec::new();
    for interval in [30, 0] {
        let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["agent"]);
        engine.sessions = engine.session_store.load_sessions().unwrap();
        engine.config.ui.branch_sync_interval = interval;
        engine
            .session_store
            .conn
            .execute(
                "update worktree_records set dev = 'not a number' where id = ?1",
                rusqlite::params![record_id_at(&engine.session_store, &worktrees[0])],
            )
            .unwrap();
        engine.update_branch_sync_sessions();
        said.push(a_terminal_opens(&mut engine).expect_err("the agent is out of reach"));
    }

    assert!(
        said[0].ends_with(
            "; it reads it again at the next branch check and at the next start, and dux.log \
             says why."
        ),
        "{}",
        said[0]
    );
    assert!(
        said[1].ends_with(
            "; it reads it again at the next start or the next change to the agents list, and \
             dux.log says why."
        ),
        "{}",
        said[1]
    );
}

/// An agent whose record could not be read, once a plan reads it, has its checkout's
/// repository read again.
#[test]
fn an_agent_whose_record_reads_again_has_its_repository_read_again() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let record = record_id_at(&engine.session_store, &worktrees[0]);
    let set_dev = |engine: &crate::engine::Engine, dev: Option<&str>| {
        engine
            .session_store
            .conn
            .execute(
                "update worktree_records set dev = ?2 where id = ?1",
                rusqlite::params![record, dev],
            )
            .unwrap();
    };
    set_dev(&engine, Some("not a number"));
    engine.update_branch_sync_sessions();
    while engine.worker_rx.try_recv().is_ok() {}

    set_dev(&engine, None);
    engine.update_branch_sync_sessions();

    pump_until(&mut engine, |event| {
        matches!(
            event,
            crate::worker::WorkerEvent::CheckoutRepositoryRead { session_id, .. }
                if session_id == "s-agent"
        )
    });
}

/// A branch-sync pass that rebuilds the plan, while another agent's record stays unread, and
/// learns from the records that an agent's worktree was replaced, has the agents list drawn
/// again.
#[test]
fn a_rebuild_that_learns_a_replaced_worktree_redraws_the_agents_list() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["unread", "agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    engine
        .session_store
        .conn
        .execute(
            "update worktree_records set dev = 'not a number' where id = ?1",
            rusqlite::params![record_id_at(&engine.session_store, &worktrees[0])],
        )
        .unwrap();
    engine.update_branch_sync_sessions();
    replaced_in_the_records(&engine.session_store, &worktrees[1]);

    let reaction =
        engine.process_worker_event(crate::worker::WorkerEvent::BranchSyncReady(Vec::new()));

    assert!(engine.worktree_replaced("s-agent"));
    let is_redraw = |reaction: &crate::engine::EventReaction| {
        matches!(reaction, crate::engine::EventReaction::RebuildLeftItems)
    };
    let redrawn = match &reaction {
        crate::engine::EventReaction::Multi(reactions) => reactions.iter().any(is_redraw),
        reaction => is_redraw(reaction),
    };
    assert!(redrawn, "{reaction:?}");
}

/// The sentences of every status the engine has sent so far.
fn statuses_sent(engine: &crate::engine::Engine) -> Vec<String> {
    let mut said = Vec::new();
    while let Ok(event) = engine.worker_rx.try_recv() {
        if let crate::worker::WorkerEvent::PollerStatus(status) = event {
            said.push(status.message);
        }
    }
    said
}

/// Lets every read of `store`'s connection through again after
/// [`SessionStore::refuse_every_read_for_tests`].
fn let_reads_through(store: &SessionStore) {
    store.conn.flush_prepared_statement_cache();
    store
        .conn
        .authorizer(None::<fn(rusqlite::hooks::AuthContext<'_>) -> rusqlite::hooks::Authorization>)
        .unwrap();
}

/// An agent dux knows was replaced, with a terminal running in its folder, whose record then
/// cannot be read once and reads again: dux.log says the read failed and why without saying
/// what the record holds, and the person hears of the programs left running only the once.
#[test]
fn a_failed_read_of_a_replaced_agents_record_is_logged_as_such_and_tells_nothing_again() {
    let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    engine.sessions = engine.session_store.load_sessions().unwrap();
    engine.config.terminal.command = "cat".to_string();
    engine.config.terminal.args = vec![];
    engine
        .create_companion_terminal("s-agent", 24, 80)
        .expect("a terminal in the agent's worktree");
    replaced_in_the_records(&engine.session_store, &worktrees[0]);
    engine.update_branch_sync_sessions();

    let reads = engine.session_store.refuse_every_read_for_tests();
    let ((), failed) = crate::logger::capture_for_test(|| engine.update_branch_sync_sessions());
    let_reads_through(&engine.session_store);
    let ((), read) = crate::logger::capture_for_test(|| engine.update_branch_sync_sessions());

    assert!(reads.load(std::sync::atomic::Ordering::SeqCst) > 0);
    let told: Vec<_> = statuses_sent(&engine)
        .into_iter()
        .filter(|said| said.contains("keep running"))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        failed.iter().any(|line| {
            line.contains("could not read the record of the agent's worktree")
                && line.contains("not authorized")
        }),
        "{failed:?}"
    );
    assert!(
        !failed
            .iter()
            .any(|line| line.contains("worktree says") || line.contains("it says")),
        "{failed:?}"
    );
    assert!(
        read.iter()
            .any(|line| line.contains("says the folder there is not the one dux made")),
        "{read:?}"
    );
}

/// An agent whose record could not be read, whose record then reads as gone or as not
/// settled, is logged as what the record says, never as being in the folder dux made.
#[test]
fn an_unread_record_that_reads_gone_or_unsettled_is_logged_as_what_it_says() {
    for (state, reason) in [("gone", Some("seen_missing")), ("removing", None)] {
        let (mut engine, _tmp, _repo, worktrees) = engine_with_records(&["agent"]);
        engine.sessions = engine.session_store.load_sessions().unwrap();
        let record = record_id_at(&engine.session_store, &worktrees[0]);
        engine
            .session_store
            .conn
            .execute(
                "update worktree_records set dev = 'not a number' where id = ?1",
                rusqlite::params![record],
            )
            .unwrap();
        engine.update_branch_sync_sessions();
        engine
            .session_store
            .conn
            .execute(
                "update worktree_records set dev = null, state = ?2, state_reason = ?3 \
                 where id = ?1",
                rusqlite::params![record, state, reason],
            )
            .unwrap();

        let ((), logged) = crate::logger::capture_for_test(|| engine.update_branch_sync_sessions());

        assert!(
            !logged
                .iter()
                .any(|line| line.contains("is the one dux made")),
            "{state}: {logged:?}"
        );
        assert!(
            logged
                .iter()
                .any(|line| line.contains("says the worktree is gone or not settled")),
            "{state}: {logged:?}"
        );
    }
}

/// The folder dux made, moved back to its path after a pass found another there, comes back
/// at a branch-sync pass only while git lists it at that path as a worktree of the project:
/// one git lists elsewhere, since it was repaired while it was aside, stays out of reach.
#[test]
fn a_pass_takes_the_folder_dux_made_back_only_where_git_lists_it() {
    let (mut engine, tmp, repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let aside = tmp.path().join("aside");
    std::fs::rename(&worktree, &aside).unwrap();
    crate::engine::test_support::git(&repo, &["worktree", "repair", aside.to_str().unwrap()]);
    another_folder_at(&worktree);
    engine
        .branch_sync_wait
        .slice_ms
        .store(5, std::sync::atomic::Ordering::Relaxed);
    engine.config.ui.branch_sync_interval = 1;
    engine.update_branch_sync_sessions();
    engine.spawn_branch_sync_worker();
    next_pass_over(&mut engine, &worktree);

    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::rename(&aside, &worktree).unwrap();
    next_pass_over(&mut engine, &worktree);
    engine
        .branch_sync_interval_secs
        .store(0, std::sync::atomic::Ordering::Relaxed);

    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("gone", Some("replaced"))
    );
    assert!(a_terminal_opens(&mut engine).is_err());
}

/// The folder dux made, moved back to its path after a look found another there, comes back
/// at a look only while it is a worktree of the project's repository: one whose link to the
/// repository was deleted stays out of reach, though git still lists it there.
#[test]
fn a_look_takes_the_folder_dux_made_back_only_while_it_is_a_worktree_of_the_repository() {
    let (mut engine, tmp, _repo, worktrees) = engine_with_records(&["agent"]);
    let worktree = worktrees[0].clone();
    engine.sessions = engine.session_store.load_sessions().unwrap();
    let aside = tmp.path().join("aside");
    std::fs::rename(&worktree, &aside).unwrap();
    another_folder_at(&worktree);
    look_ended(&engine);
    pump_until(&mut engine, |event| {
        matches!(event, crate::worker::WorkerEvent::WorktreeVerdicts(_))
    });

    std::fs::remove_dir_all(&worktree).unwrap();
    std::fs::remove_file(aside.join(".git")).unwrap();
    std::fs::rename(&aside, &worktree).unwrap();
    look_ended(&engine);
    while let Ok(event) = engine
        .worker_rx
        .recv_timeout(std::time::Duration::from_millis(200))
    {
        let _ = engine.process_worker_event(event);
    }

    assert_eq!(
        state_at(&engine.session_store, &worktree),
        state("gone", Some("replaced"))
    );
    assert!(a_terminal_opens(&mut engine).is_err());
}
