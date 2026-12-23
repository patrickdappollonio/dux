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
        assert!(std::time::Instant::now() < deadline, "the read never answered");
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
