//! The agent records: written with the agent, closed with its delete or its
//! project's removal, and kept for good with what dux deleted about it.

use rusqlite::params;
use serde_json::Value;

use crate::engine::test_support::{sample_session, sample_standalone_session};
use crate::model::{AgentSession, AgentWorkspace, DirectoryIdentity, FolderMark, FolderOrigin};
use crate::storage::{CreatedFolderFate, PendingFolderRemoval, SessionStore};

fn store() -> (tempfile::TempDir, SessionStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
    (dir, store)
}

/// One `agent_records` row, as the columns a test asserts read back.
#[derive(Debug, PartialEq)]
struct Row {
    recorded_how: String,
    names: Vec<String>,
    project_id: Option<String>,
    project_name: Option<String>,
    provider_first: Option<String>,
    provider_last: Option<String>,
    workspace_kind: String,
    directory: Option<String>,
    folder_origin: Option<String>,
    folder_fate: Option<String>,
    created_at: Option<String>,
    deleted: bool,
    deleted_how: Option<String>,
    branches: Option<Value>,
    pull_requests: Option<Value>,
    tabs: Option<Value>,
    branch_renamed_to: Option<String>,
    pull_request_prefs: Option<Value>,
}

fn rows(store: &SessionStore, agent_id: &str) -> Vec<Row> {
    let json = |text: Option<String>| text.map(|text| serde_json::from_str(&text).unwrap());
    let mut stmt = store
        .conn
        .prepare(
            "select recorded_how, names, project_id, project_name, provider_first, \
             provider_last, workspace_kind, directory, folder_origin, folder_fate, created_at, \
             deleted_at, deleted_how, branches, pull_requests, tabs, branch_renamed_to, \
             pull_request_prefs from agent_records where agent_id = ?1 order by seq",
        )
        .unwrap();
    stmt.query_map(params![agent_id], |row| {
        Ok(Row {
            recorded_how: row.get(0)?,
            names: serde_json::from_str(&row.get::<_, String>(1)?).unwrap(),
            project_id: row.get(2)?,
            project_name: row.get(3)?,
            provider_first: row.get(4)?,
            provider_last: row.get(5)?,
            workspace_kind: row.get(6)?,
            directory: row.get(7)?,
            folder_origin: row.get(8)?,
            folder_fate: row.get(9)?,
            created_at: row.get(10)?,
            deleted: row.get::<_, Option<String>>(11)?.is_some(),
            deleted_how: row.get(12)?,
            branches: json(row.get(13)?),
            pull_requests: json(row.get(14)?),
            tabs: json(row.get(15)?),
            branch_renamed_to: row.get(16)?,
            pull_request_prefs: json(row.get(17)?),
        })
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

fn only(store: &SessionStore, agent_id: &str) -> Row {
    let mut found = rows(store, agent_id);
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
}

fn managed(id: &str) -> AgentSession {
    let mut session = sample_session(id, "p1", &format!("dux/{id}"));
    if let Some(managed) = session.workspace.as_managed_mut() {
        managed.project_path = Some("/code/widget".to_string());
    }
    session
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

fn add_project(store: &SessionStore) {
    store.run_sql_for_tests(
        "insert into projects (id, path, name, created_at, updated_at) \
             values ('p1', '/code/widget', 'widget', 'x', 'x')",
    );
}

/// What dux deletes today with an agent: its branch history and former branch
/// names, the branch name dux renamed to, its pull requests and how it lists
/// them, an extra tab and each tab's conversation.
fn seed_what_a_delete_drops(store: &SessionStore, id: &str) {
    store.run_sql_for_tests(&format!(
        "insert or replace into session_branch_history (session_id, branch_name, born_here, tip_oid, \
          first_seen_at) values ('{id}', 'dux/{id}', 1, 'abc', '2026-01-01T00:00:00Z'), \
          ('{id}', 'feature', 0, 'def', '2026-01-02T00:00:00Z'); \
         insert into session_branch_former_names (session_id, branch_name, former_name, \
          renamed_at) values ('{id}', 'feature', 'feature-old', '2026-01-03T00:00:00Z'); \
         insert into session_pull_requests (session_id, host, owner_repo, pr_number, state, \
          title, url, found, first_recorded_at) values ('{id}', 'github.com', 'ada/widget', 42, \
          'MERGED', 'Make it fast', 'https://github.com/ada/widget/pull/42', 1, \
          '2026-01-04T00:00:00Z'); \
         insert into session_minted_branch_renames (session_id, branch_name) \
          values ('{id}', 'feature'); \
         insert into session_pr_prefs (session_id, sort_mode, hide_created_before) \
          values ('{id}', 'newest', '2026-01-08T00:00:00Z'); \
         insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
          values ('{id}-extra', '{id}', 'codex', 1, '2026-01-05T00:00:00Z'); \
         insert into tab_conversations (tab_id, provider, cli, conversation_id, updated_at) \
          values ('{id}-slot', 'claude', 'claude', 'conv-first', '2026-01-06T00:00:00Z'), \
          ('{id}-extra', 'codex', 'codex', 'conv-extra', '2026-01-07T00:00:00Z');"
    ));
}

/// The record of a deleted agent keeps every name it had and what the delete
/// dropped from the live tables, and nothing that loads agents returns it.
#[test]
fn a_deleted_agent_keeps_its_record_with_its_names_branches_pull_requests_and_tabs() {
    let (_dir, store) = store();
    add_project(&store);
    let mut session = managed("s1");
    store.create_session(&session).unwrap();
    let created = only(&store, "s1");
    assert_eq!(created.recorded_how, "at_create");
    assert!(!created.deleted);
    for title in ["renamed", "renamed", "again", "s1-title"] {
        session.title = Some(title.to_string());
        store.upsert_session(&session).unwrap();
    }
    session.provider = crate::model::ProviderKind::new("codex");
    session.started_providers = vec!["claude".to_string(), "codex".to_string()];
    store.upsert_session(&session).unwrap();
    seed_what_a_delete_drops(&store, "s1");

    store.delete_session("s1").unwrap();

    assert!(store.load_sessions().unwrap().is_empty());
    let record = only(&store, "s1");
    assert!(record.deleted);
    assert_eq!(record.deleted_how.as_deref(), Some("agent_delete"));
    assert_eq!(record.names, ["s1-title", "renamed", "again", "s1-title"]);
    assert_eq!(record.project_id.as_deref(), Some("p1"));
    assert_eq!(record.project_name.as_deref(), Some("widget"));
    assert_eq!(record.provider_first.as_deref(), Some("claude"));
    assert_eq!(record.provider_last.as_deref(), Some("codex"));
    assert_eq!(record.directory.as_deref(), Some("/tmp/s1-worktree"));
    assert_eq!(record.workspace_kind, "managed");
    assert!(record.created_at.is_some());
    let branches = record.branches.unwrap();
    assert_eq!(branches[0]["name"], "dux/s1");
    assert_eq!(branches[0]["born_here"], 1);
    assert_eq!(branches[1]["name"], "feature");
    assert_eq!(branches[1]["tip_oid"], "def");
    assert_eq!(branches[1]["former_names"][0]["name"], "feature-old");
    let prs = record.pull_requests.unwrap();
    assert_eq!(prs[0]["pr_number"], 42);
    assert_eq!(prs[0]["owner_repo"], "ada/widget");
    assert_eq!(prs[0]["state"], "MERGED");
    let tabs = record.tabs.unwrap();
    assert_eq!(tabs[0]["id"], "s1-slot");
    assert_eq!(tabs[0]["conversations"][0]["conversation_id"], "conv-first");
    assert_eq!(tabs[1]["id"], "s1-extra");
    assert_eq!(tabs[1]["conversations"][0]["conversation_id"], "conv-extra");
    assert_eq!(record.branch_renamed_to.as_deref(), Some("feature"));
    let prefs = record.pull_request_prefs.unwrap();
    assert_eq!(prefs["sort_mode"], "newest");
    assert_eq!(prefs["hide_created_before"], "2026-01-08T00:00:00Z");
}

#[test]
fn removing_a_project_closes_its_agents_records_and_no_others() {
    let (_dir, store) = store();
    add_project(&store);
    store.create_session(&managed("s1")).unwrap();
    seed_what_a_delete_drops(&store, "s1");
    store
        .create_session(&sample_standalone_session("sa1", "/home/ada/notes"))
        .unwrap();

    store.remove_project_records("p1").unwrap();

    let record = only(&store, "s1");
    assert_eq!(record.deleted_how.as_deref(), Some("project_removed"));
    assert_eq!(record.tabs.unwrap()[1]["id"], "s1-extra");
    assert_eq!(record.pull_requests.unwrap()[0]["pr_number"], 42);
    let standalone = only(&store, "sa1");
    assert!(!standalone.deleted);
    assert_eq!(standalone.project_id, None);
    assert_eq!(standalone.directory.as_deref(), Some("/home/ada/notes"));
    assert_eq!(standalone.folder_origin.as_deref(), Some("chosen"));
}

/// A folder dux created is kept when the delete keeps it, and otherwise is
/// being removed until its removal says how it ended; a folder the person chose
/// has no fate to record.
#[test]
fn a_created_folder_has_its_fate_recorded_with_its_agent() {
    let (_dir, store) = store();
    for (id, folder) in [
        ("kept", "/agents/kept"),
        ("removed", "/agents/removed"),
        ("partly", "/agents/partly"),
    ] {
        store.create_session(&created_folder(id, folder)).unwrap();
    }
    store
        .create_session(&sample_standalone_session("chosen", "/home/ada/notes"))
        .unwrap();
    let pending = |id: &str| PendingFolderRemoval {
        session_id: id.to_string(),
        label: id.to_string(),
        path: format!("/agents/{id}"),
        identity: DirectoryIdentity {
            device: 7,
            inode: 8,
            mark: Some(FolderMark([0x5a; 16])),
        },
    };

    store.delete_session("kept").unwrap();
    store.delete_session("chosen").unwrap();
    for id in ["removed", "partly"] {
        store
            .delete_session_with_folder_removal(id, Some(&pending(id)))
            .unwrap();
    }
    assert_eq!(
        only(&store, "removed").folder_fate.as_deref(),
        Some("removing")
    );
    store
        .delete_pending_folder_removal("removed", CreatedFolderFate::Removed)
        .unwrap();
    store
        .delete_pending_folder_removal("partly", CreatedFolderFate::PartlyRemoved)
        .unwrap();

    let fate = |id: &str| only(&store, id).folder_fate;
    assert_eq!(fate("kept").as_deref(), Some("kept"));
    assert_eq!(fate("removed").as_deref(), Some("removed"));
    assert_eq!(fate("partly").as_deref(), Some("partly_removed"));
    assert_eq!(fate("chosen"), None);
    assert_eq!(
        only(&store, "kept").folder_origin.as_deref(),
        Some("created")
    );
    assert_eq!(store.load_pending_folder_removals().unwrap(), Vec::new());
}

/// An id used again is a new agent: it gets a row of its own, and the first
/// agent's row stays exactly as its delete left it.
#[test]
fn a_reused_agent_id_gets_a_new_record_and_the_old_one_stays() {
    let (_dir, store) = store();
    store.create_session(&managed("s1")).unwrap();
    store.delete_session("s1").unwrap();
    let first = only(&store, "s1");

    let mut again = managed("s1");
    again.title = Some("second life".to_string());
    store.create_session(&again).unwrap();
    store.upsert_session(&again).unwrap();

    let found = rows(&store, "s1");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0], first);
    assert!(!found[1].deleted);
    assert_eq!(found[1].names, ["second life"]);
}

/// A delete or a create the database refuses part way changes no record: the
/// agent stays listed with its record live, or never exists and has none.
#[test]
fn a_refused_write_leaves_the_records_as_they_were() {
    let (_dir, store) = store();
    store.create_session(&managed("s1")).unwrap();
    store.run_sql_for_tests(
        "create trigger refuse_delete before delete on agent_sessions \
         begin select raise(abort, 'disk full'); end; \
         create trigger refuse_insert before insert on agent_sessions \
         begin select raise(abort, 'disk full'); end;",
    );

    assert!(store.delete_session("s1").is_err());
    assert!(store.create_session(&managed("s2")).is_err());

    assert_eq!(store.load_sessions().unwrap().len(), 1);
    assert!(!only(&store, "s1").deleted);
    assert_eq!(rows(&store, "s2"), Vec::new());
}

/// Deleted through the engine, keeping its worktree, an agent leaves every list
/// and the next start's load; its record is closed and its worktree stays.
#[test]
fn an_agent_deleted_through_the_engine_is_closed_and_listed_nowhere() {
    use crate::engine::test_support::{agent_worktree, delete_through_pipeline, repo, test_engine};
    let (mut engine, tmp) = test_engine();
    let repo = repo(tmp.path());
    engine
        .projects
        .push(crate::engine::test_support::sample_project(
            "p1",
            repo.to_str().unwrap(),
        ));
    let worktree = agent_worktree(&mut engine, tmp.path(), &repo, "agent");
    let session = engine.sessions.last().unwrap().clone();
    engine.session_store.create_session(&session).unwrap();

    delete_through_pipeline(
        &mut engine,
        "s-agent",
        crate::engine::WorktreeOnDelete::Keep,
        None,
    )
    .unwrap()
    .expect("the agent was there");

    assert!(engine.sessions.iter().all(|s| s.id != "s-agent"));
    assert!(engine.spine().sessions.iter().all(|s| s.id != "s-agent"));
    assert!(worktree.is_dir());
    let reopened = SessionStore::open(&engine.paths.sessions_db_path).unwrap();
    assert!(reopened.load_sessions().unwrap().is_empty());
    let record = only(&reopened, "s-agent");
    assert_eq!(record.deleted_how.as_deref(), Some("agent_delete"));
    assert_eq!(
        record.directory.as_deref(),
        Some(worktree.to_str().unwrap())
    );
}

/// Removing a project through the engine, keeping its worktrees, closes its
/// agents' records as removed with their project, and no list shows them.
#[test]
fn a_project_removed_through_the_engine_closes_its_agents_records() {
    use crate::engine::test_support::{sample_project, test_engine};
    let (mut engine, _tmp) = test_engine();
    engine.projects.push(sample_project("p1", "/code/widget"));
    let session = managed("s1");
    engine.session_store.create_session(&session).unwrap();
    engine.sessions.push(session);

    engine
        .apply(crate::engine::Command::RemoveProject {
            project_id: "p1".to_string(),
            project_name: "widget".to_string(),
        })
        .unwrap();

    let listed: Vec<String> = engine.spine().sessions.into_iter().map(|s| s.id).collect();
    assert_eq!(listed, Vec::<String>::new());
    assert!(engine.session_store.load_sessions().unwrap().is_empty());
    let record = only(&engine.session_store, "s1");
    assert_eq!(record.deleted_how.as_deref(), Some("project_removed"));
}

/// What became of a folder dux created, as the engine's removal of it ended:
/// deleted, found already gone, or kept because it is not the folder dux made.
#[test]
fn the_engine_records_how_the_removal_of_a_created_folder_ended() {
    use crate::engine::test_support::test_engine;
    use crate::engine::{FolderOnDelete, WorktreeOnDelete};
    let (mut engine, tmp) = test_engine();
    let root = tmp.path().join("agents");
    for (id, before) in [
        ("removed", None),
        ("missing", Some("gone")),
        ("kept", Some("replaced")),
    ] {
        let created = crate::agent_folders::create_agent_folder(&root, id).unwrap();
        let mut session = sample_standalone_session(id, &created.path.to_string_lossy());
        session.workspace = AgentWorkspace::Folder(crate::model::FolderWorkspace {
            folder_path: created.path.to_string_lossy().into_owned(),
            origin: FolderOrigin::CreatedByDux(created.identity),
        });
        engine.session_store.create_session(&session).unwrap();
        engine.sessions.push(session);
        match before {
            Some("gone") => std::fs::remove_dir_all(&created.path).unwrap(),
            Some(_) => {
                std::fs::rename(&created.path, tmp.path().join("moved")).unwrap();
                std::fs::create_dir(&created.path).unwrap();
            }
            None => {}
        }
        let outcome = engine.begin_delete_session_full(
            id,
            WorktreeOnDelete::Keep,
            &crate::branch_history::BranchDeleteRequest::from_legacy(None),
            FolderOnDelete::Remove,
        );
        assert!(
            matches!(
                outcome,
                crate::engine::BeginDeleteSessionOutcome::Inline { .. }
            ),
            "{outcome:?}"
        );
        engine.finish_delete_session(id).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !engine
            .session_store
            .load_pending_folder_removals()
            .unwrap()
            .is_empty()
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the removal of {id} never ended"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    for id in ["removed", "missing", "kept"] {
        assert_eq!(
            only(&engine.session_store, id).folder_fate.as_deref(),
            Some(id),
            "{id}"
        );
    }
}
