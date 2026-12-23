//! The records never stop what dux does, never state a guess as a fact, and
//! answer the owner's questions from the database alone.

use rusqlite::params;

use crate::engine::test_support::{sample_session, sample_standalone_session};
use crate::model::{AgentSession, AgentWorkspace, DirectoryIdentity, FolderMark, FolderOrigin};
use crate::storage::{
    NewWorktreeRecord, PendingFolderRemoval, RecordProject, SessionStore, WorktreeBranchOrigin,
    WorktreeOrigin, WorktreeRecordedHow, WorktreeState,
};

fn store() -> (tempfile::TempDir, std::path::PathBuf, SessionStore) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.sqlite3");
    let store = SessionStore::open(&path).unwrap();
    (dir, path, store)
}

fn count(store: &SessionStore, sql: &str) -> i64 {
    store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn text(store: &SessionStore, sql: &str) -> Option<String> {
    store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn worktree(path: &str) -> NewWorktreeRecord<'_> {
    NewWorktreeRecord {
        project: RecordProject {
            id: "p1",
            name: Some("widget"),
            path: Some("/code/widget"),
        },
        path,
        path_in_root: None,
        branch: Some("dux/otter"),
        branch_origin: Some(WorktreeBranchOrigin::Created),
    }
}

fn created_folder(id: &str, folder: &str) -> AgentSession {
    let mut session = sample_standalone_session(id, folder);
    session.workspace = AgentWorkspace::Folder(crate::model::FolderWorkspace {
        folder_path: folder.to_string(),
        origin: FolderOrigin::CreatedByDux(DirectoryIdentity {
            device: 7,
            inode: 8,
            mark: Some(FolderMark([0x5a; 16])),
        }),
    });
    session
}

/// Triggers that refuse every write to the record tables, as a database whose
/// records cannot be written would.
const REFUSE_RECORD_WRITES: &str = "\
    create trigger refuse_agent_insert before insert on agent_records \
    begin select raise(abort, 'records refused'); end; \
    create trigger refuse_agent_update before update on agent_records \
    begin select raise(abort, 'records refused'); end; \
    create trigger refuse_worktree_insert before insert on worktree_records \
    begin select raise(abort, 'records refused'); end; \
    create trigger refuse_worktree_update before update on worktree_records \
    begin select raise(abort, 'records refused'); end;";

/// With every record write refused, an agent is still created, saved, deleted,
/// a project still removed and the database still opened, and each refusal is
/// written to dux.log.
#[test]
fn a_record_that_cannot_be_written_stops_nothing_dux_does() {
    let (_dir, path, store) = store();
    store.run_sql_for_tests(REFUSE_RECORD_WRITES);
    store.run_sql_for_tests(
        "insert into projects (id, path, name, created_at, updated_at) \
         values ('p1', '/code/widget', 'widget', 'x', 'x')",
    );

    let ((), logged) = crate::logger::capture_for_test(|| {
        let mut session = sample_session("s1", "p1", "dux/s1");
        store.create_session(&session).unwrap();
        session.title = Some("renamed".to_string());
        store.upsert_session(&session).unwrap();
        store
            .create_session(&sample_session("s2", "p1", "dux/s2"))
            .unwrap();
        store.delete_session("s1").unwrap();
        store
            .create_session(&created_folder("f1", "/agents/f1"))
            .unwrap();
        store.remove_project_records("p1").unwrap();
        drop(SessionStore::open(&path).unwrap());
    });

    let ids: Vec<String> = store
        .load_sessions()
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(ids, ["f1"]);
    assert_eq!(count(&store, "select count(*) from agent_records"), 0);
    assert!(
        logged.iter().any(|line| line.contains("records refused")),
        "{logged:?}"
    );
}

/// Triggers that end the whole transaction when a record is written, as SQLite
/// does on a full disk, an I/O error or a busy database.
const END_THE_TRANSACTION_ON_RECORD_WRITES: &str = "\
    create trigger end_on_agent_insert before insert on agent_records \
    begin select raise(rollback, 'the disk is full'); end; \
    create trigger end_on_agent_update before update on agent_records \
    begin select raise(rollback, 'the disk is full'); end;";

/// A record write that ends the transaction it runs in fails the delete and the
/// create it is part of, with none of their rows changed.
#[test]
fn a_record_write_that_ends_the_transaction_leaves_a_delete_and_a_create_undone() {
    let (_dir, _path, store) = store();
    store.run_sql_for_tests(
        "insert into projects (id, path, name, created_at, updated_at) \
         values ('p1', '/code/widget', 'widget', 'x', 'x')",
    );
    store
        .create_session(&created_folder("kept", "/agents/kept"))
        .unwrap();
    let rows_of = |id: &str| {
        count(
            &store,
            &format!(
                "select (select count(*) from agent_sessions where id = '{id}') \
                 + (select count(*) from agent_tabs where session_id = '{id}') \
                 + (select count(*) from session_branch_history where session_id = '{id}') \
                 + (select count(*) from pending_folder_removals where session_id = '{id}')"
            ),
        )
    };
    let before = rows_of("kept");
    store.run_sql_for_tests(END_THE_TRANSACTION_ON_RECORD_WRITES);

    let deleted = store.delete_session_with_folder_removal(
        "kept",
        Some(&PendingFolderRemoval {
            session_id: "kept".to_string(),
            label: "kept".to_string(),
            path: "/agents/kept".to_string(),
            identity: DirectoryIdentity {
                device: 7,
                inode: 8,
                mark: Some(FolderMark([0x5a; 16])),
            },
        }),
    );
    let created = store.create_session(&sample_session("new", "p1", "dux/new"));

    assert!(deleted.is_err(), "the delete said it worked");
    assert!(created.is_err(), "the create said it worked");
    assert_eq!(rows_of("kept"), before);
    assert_eq!(rows_of("new"), 0);
}

/// A session at `place` under the worktrees folder beside the database at `db`,
/// on a branch it was adopted with or one dux created.
fn in_worktrees_folder(
    id: &str,
    db: &std::path::Path,
    place: &str,
    provenance: crate::model::BranchProvenance,
) -> AgentSession {
    let mut session = sample_session(id, "p1", id);
    if let AgentWorkspace::Managed(managed) = &mut session.workspace {
        managed.worktree_path = db
            .with_file_name("worktrees")
            .join(place)
            .to_string_lossy()
            .into_owned();
        managed.branch_provenance = provenance;
    }
    session
}

/// Every worktree record inside dux's worktrees folder holds its place there: one
/// an adopted agent writes, which dux cannot say it made, and one rebuilt at an open.
#[test]
fn a_worktree_in_the_worktrees_folder_is_recorded_with_its_place_there() {
    let (_dir, path, store) = store();
    let adopted = in_worktrees_folder(
        "adopted",
        &path,
        "widget/adopted",
        crate::model::BranchProvenance::Adopted,
    );
    store.create_session(&adopted).unwrap();
    store.run_sql_for_tests(REFUSE_RECORD_WRITES);
    store
        .create_session(&in_worktrees_folder(
            "older",
            &path,
            "widget/older",
            crate::model::BranchProvenance::CreatedByDux,
        ))
        .unwrap();
    store.run_sql_for_tests(
        "drop trigger refuse_agent_insert; drop trigger refuse_agent_update; \
         drop trigger refuse_worktree_insert; drop trigger refuse_worktree_update;",
    );
    drop(store);

    let store = SessionStore::open(&path).unwrap();

    let rows: Vec<(String, String, String, Option<String>)> = {
        let mut stmt = store
            .conn
            .prepare(
                "select origin, recorded_how, branch_origin, path_in_root \
                 from worktree_records order by id",
            )
            .unwrap();
        stmt.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    };
    let row = |origin: &str, how: &str, branch: &str, place: &str| {
        (
            origin.to_string(),
            how.to_string(),
            branch.to_string(),
            Some(place.to_string()),
        )
    };
    assert_eq!(
        rows,
        [
            row("unknown", "at_adopt", "adopted", "widget/adopted"),
            row("created", "found_at_start", "created", "widget/older"),
        ]
    );
}

/// A store whose folder is reached through a link, so the path a create claims
/// under dux's worktrees folder and the path git names differ in spelling: the
/// claimed path, git's path, and the store.
fn store_through_a_link() -> (tempfile::TempDir, String, String, SessionStore) {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let store = SessionStore::open(&link.join("sessions.sqlite3")).unwrap();
    let claimed = link.join("worktrees/widget/otter");
    let named = real.join("worktrees/widget/otter");
    (
        dir,
        claimed.to_string_lossy().into_owned(),
        named.to_string_lossy().into_owned(),
        store,
    )
}

/// The live worktree records: path, state and why.
fn live_worktrees(store: &SessionStore) -> Vec<(String, String, Option<String>)> {
    let mut stmt = store
        .conn
        .prepare(
            "select path, state, state_reason from worktree_records \
             where state in ('creating', 'present', 'removing') order by id",
        )
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// A create whose write that git made the worktree failed leaves its record
/// creating at the path it claimed: the agent saved at the path git named takes
/// that record, so the worktree has one live record, and a failed create's
/// rollback settles it.
#[test]
fn a_create_whose_made_write_failed_keeps_one_record_its_agent_or_rollback_finds() {
    let (_dir, claimed, named, store) = store_through_a_link();
    let mut session = sample_session("s1", "p1", "otter");
    if let AgentWorkspace::Managed(managed) = &mut session.workspace {
        managed.worktree_path.clone_from(&named);
    }
    let claim = |store: &SessionStore, claimed: &str| {
        store.claim_worktree_record(&worktree(claimed)).unwrap()
    };

    claim(&store, &claimed);
    store.create_session(&session).unwrap();
    assert_eq!(
        live_worktrees(&store),
        [(named.clone(), "present".to_string(), None)]
    );

    let (_dir, claimed, _named, store) = store_through_a_link();
    let id = claim(&store, &claimed);
    store
        .worktree_record_rolled_back(id, crate::storage::WorktreeLook::Missing, None)
        .unwrap();
    assert_eq!(live_worktrees(&store), []);
    assert_eq!(
        count(
            &store,
            "select count(*) from worktree_records \
             where state = 'removed' and state_reason = 'create_rollback'"
        ),
        1,
        "{claimed}"
    );
}

/// An open of a database whose records are up to date changes no schema: the
/// view is not dropped and made again.
#[test]
fn an_open_with_nothing_new_rewrites_no_schema() {
    let (_dir, path, store) = store();
    let version = |store: &SessionStore| count(store, "pragma schema_version");
    let before = version(&store);
    drop(store);

    let store = SessionStore::open(&path).unwrap();

    assert_eq!(version(&store), before);
}

/// An agent whose record names a worktree that was removed, never made or is
/// gone keeps that one worktree record through every open.
#[test]
fn the_repair_adds_no_second_worktree_record_for_an_agent_that_has_one() {
    let (_dir, path, store) = store();
    let mut sessions = Vec::new();
    for (id, state) in [
        ("removed", WorktreeState::Removed),
        ("not-made", WorktreeState::NotMade),
        ("gone", WorktreeState::Gone),
    ] {
        let session = sample_session(id, "p1", &format!("dux/{id}"));
        let at = session.directory().to_string();
        let record = store
            .record_worktree(
                &worktree(&at),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store.create_session(&session).unwrap();
        store.set_worktree_state(record, state, None).unwrap();
        sessions.push(session);
    }
    drop(store);

    drop(SessionStore::open(&path).unwrap());
    let store = SessionStore::open(&path).unwrap();

    assert_eq!(count(&store, "select count(*) from worktree_records"), 3);
    assert_eq!(
        count(
            &store,
            "select count(*) from agent_records a join worktree_records w \
             on w.id = a.worktree_id and w.path = a.directory"
        ),
        3
    );
}

/// The open whose repair could not commit leaves the label of what it would
/// have rebuilt to the next open: rows rebuilt at the update, not found at a start.
#[test]
fn a_first_repair_that_fails_leaves_the_next_open_labelling_rows_as_rebuilt() {
    let (_dir, path, store) = store();
    store
        .upsert_session(&sample_session("s1", "p1", "dux/s1"))
        .unwrap();
    store.run_sql_for_tests(
        "delete from app_state where key = 'records_rebuilt'; \
         create trigger refuse_agent_insert before insert on agent_records \
         begin select raise(abort, 'records refused'); end;",
    );
    drop(store);

    drop(SessionStore::open(&path).unwrap());
    let store = SessionStore::open_live(&path).unwrap();
    store.run_sql_for_tests("drop trigger refuse_agent_insert");
    drop(store);
    let store = SessionStore::open(&path).unwrap();

    assert_eq!(
        text(
            &store,
            "select recorded_how from agent_records where agent_id = 's1'"
        )
        .as_deref(),
        Some("update_from_agent")
    );
    assert_eq!(
        text(&store, "select recorded_how from worktree_records").as_deref(),
        Some("update_from_agent")
    );
}

/// What became of a folder dux created is a guess when nothing recorded it: an
/// agent whose row went without its delete, and a removal whose row went
/// without saying how it ended, have a folder whose fate is unknown.
#[test]
fn a_created_folder_nothing_recorded_the_end_of_has_an_unknown_fate() {
    let (_dir, path, store) = store();
    store
        .create_session(&created_folder("vanished", "/agents/vanished"))
        .unwrap();
    store
        .create_session(&created_folder("lost", "/agents/lost"))
        .unwrap();
    store
        .delete_session_with_folder_removal(
            "lost",
            Some(&PendingFolderRemoval {
                session_id: "lost".to_string(),
                label: "lost".to_string(),
                path: "/agents/lost".to_string(),
                identity: DirectoryIdentity {
                    device: 7,
                    inode: 8,
                    mark: Some(FolderMark([0x5a; 16])),
                },
            }),
        )
        .unwrap();
    store.run_sql_for_tests(
        "delete from agent_sessions where id = 'vanished'; \
         delete from pending_folder_removals where session_id = 'lost';",
    );
    drop(store);

    let store = SessionStore::open(&path).unwrap();

    let fate = |id: &str| {
        store
            .conn
            .query_row(
                "select folder_fate from agent_records where agent_id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
    };
    assert_eq!(fate("vanished").as_deref(), Some("unknown"));
    assert_eq!(fate("lost").as_deref(), Some("unknown"));
}

/// A link at the path a create claims hides a live record at the path git
/// names: the made worktree ends that record and stands as the one live there.
#[test]
fn a_worktree_made_where_git_names_a_live_record_ends_that_record() {
    let (_dir, _path, store) = store();
    let old = store
        .record_worktree(
            &worktree("/real/w/a"),
            WorktreeOrigin::Created,
            WorktreeRecordedHow::AtCreate,
        )
        .unwrap();
    let claimed = store.claim_worktree_record(&worktree("/link/w/a")).unwrap();

    store
        .worktree_record_made(claimed, "/real/w/a", None, None)
        .unwrap();

    let state = |id: super::WorktreeRecordId| {
        store
            .conn
            .query_row(
                "select state, state_reason, path from worktree_records where id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap()
    };
    let (state_old, reason_old, _): (String, Option<String>, String) = state(old);
    assert_eq!(
        (state_old.as_str(), reason_old.as_deref()),
        ("gone", Some("path_reused"))
    );
    let (state_new, _, path_new): (String, Option<String>, String) = state(claimed);
    assert_eq!(
        (state_new.as_str(), path_new.as_str()),
        ("present", "/real/w/a")
    );
}

/// Saving an agent writes its row and the name its record follows in one
/// commit, so neither lands without the other.
#[test]
fn saving_an_agent_and_its_name_is_one_commit() {
    let (_dir, _path, store) = store();
    let mut session = sample_session("s1", "p1", "dux/s1");
    store.create_session(&session).unwrap();
    let commits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = std::sync::Arc::clone(&commits);
    store
        .conn
        .commit_hook(Some(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            false
        }))
        .unwrap();

    session.title = Some("renamed".to_string());
    store.upsert_session(&session).unwrap();

    store.conn.commit_hook(None::<fn() -> bool>).unwrap();
    assert_eq!(commits.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(
        text(&store, "select names ->> '$[#-1]' from agent_records").as_deref(),
        Some("renamed")
    );
}

/// An agent's names are the one it was shown under when created and every
/// title it was given: an untitled agent that follows the branch checked out
/// in its worktree gains no name when the branch changes, since the branch
/// history keeps its branches.
#[test]
fn an_untitled_agent_that_follows_its_branch_gains_no_name_from_it() {
    let (_dir, _path, store) = store();
    let mut session = sample_session("s1", "p1", "feature");
    session.title = None;
    store.create_session(&session).unwrap();

    for branch in ["main", "fix", "feature"] {
        session.workspace.set_branch_name(branch);
        store.upsert_session(&session).unwrap();
    }
    session.title = Some("Fox".to_string());
    store.upsert_session(&session).unwrap();
    session.title = None;
    store.upsert_session(&session).unwrap();

    assert_eq!(
        text(&store, "select names from agent_records").as_deref(),
        Some(r#"["feature","Fox"]"#)
    );
}

/// A create that finds a live record under its own id, which a delete that
/// could not close it left, closes that one as not recorded and gets its own.
#[test]
fn a_create_that_finds_a_live_record_under_its_id_closes_it_and_gets_its_own() {
    let (_dir, _path, store) = store();
    store.run_sql_for_tests(
        "insert into agent_records (agent_id, recorded_how, names, workspace_kind) \
         values ('s1', 'at_create', '[\"before\"]', 'managed')",
    );

    store
        .create_session(&sample_session("s1", "p1", "dux/s1"))
        .unwrap();

    let mut stmt = store
        .conn
        .prepare(
            "select names, recorded_how, deleted_at is not null, deleted_how \
             from agent_records where agent_id = 's1' order by seq",
        )
        .unwrap();
    let rows: Vec<(String, String, bool, Option<String>)> = stmt
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        [
            (
                r#"["before"]"#.to_string(),
                "at_create".to_string(),
                true,
                Some("not_recorded".to_string())
            ),
            (
                r#"["s1-title"]"#.to_string(),
                "at_create".to_string(),
                false,
                None
            ),
        ]
    );
}

/// The queries the contributor page gives: whether dux ever created an agent
/// with a given id or a given name, and how many it created, deleted and still
/// has, asked of a database holding every case.
#[test]
fn the_agent_queries_answer_on_a_mixed_database() {
    let (_dir, _path, store) = store();
    let named = |id: &str, title: &str| {
        let mut session = sample_session(id, "p1", &format!("dux/{id}"));
        session.title = Some(title.to_string());
        session
    };
    store.create_session(&named("a1", "otter")).unwrap();
    store.delete_session("a1").unwrap();
    store.create_session(&named("a1", "badger")).unwrap();
    let mut ferret = named("a2", "ferret");
    store.create_session(&ferret).unwrap();
    ferret.title = Some("weasel".to_string());
    store.upsert_session(&ferret).unwrap();
    store
        .create_session(&sample_standalone_session("a3", "/home/ada/notes"))
        .unwrap();
    store.delete_session("a3").unwrap();

    let ever_id = |id: &str| -> bool {
        store
            .conn
            .query_row(
                "select exists(select 1 from agent_records where agent_id = ?1)",
                params![id],
                |row| row.get(0),
            )
            .unwrap()
    };
    let ever_name = |name: &str| -> bool {
        store
            .conn
            .query_row(
                "select exists(select 1 from agent_records a, json_each(a.names) n \
                 where n.value = ?1)",
                params![name],
                |row| row.get(0),
            )
            .unwrap()
    };
    let counts: (i64, i64, i64) = store
        .conn
        .query_row(
            "select count(*), count(deleted_at), count(*) - count(deleted_at) \
             from agent_records",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();

    assert!(ever_id("a1") && ever_id("a3"));
    assert!(!ever_id("a4"));
    for name in ["otter", "badger", "ferret", "weasel", "a3-title"] {
        assert!(ever_name(name), "{name}");
    }
    assert!(!ever_name("stoat"));
    assert_eq!(counts, (4, 2, 2));
}
