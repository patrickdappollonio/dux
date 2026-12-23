//! Worktree records written by the create jobs, with real git: a create claims
//! the worktree's record before git makes it, an adopted worktree keeps its one
//! record, and the person's worktree gets a record of its own.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use rusqlite::params;

use crate::engine::test_support::{git, repo, sample_project};
use crate::model::AgentSession;
use crate::storage::SessionStore;
use crate::worker::{CreateAgentRequest, WorkerEvent};

/// A repository with one commit, dux's folders beside it, and an opened database.
struct Fixture {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    paths: crate::config::DuxPaths,
    project: crate::model::Project,
}

impl Fixture {
    fn new() -> Self {
        Self::with_worktrees_folder(|_| {})
    }

    /// A fixture whose worktrees folder is a link to a folder elsewhere.
    fn with_linked_worktrees_folder() -> Self {
        Self::with_worktrees_folder(|worktrees| {
            let elsewhere = worktrees.parent().unwrap().parent().unwrap().join("disk");
            std::fs::create_dir_all(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, worktrees).unwrap();
        })
    }

    /// A fixture whose worktrees folder `make` creates before the database opens.
    fn with_worktrees_folder(make: impl FnOnce(&Path)) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = repo(tmp.path());
        let root = tmp.path().join("dux");
        std::fs::create_dir_all(&root).unwrap();
        make(&root.join("worktrees"));
        let paths = crate::config::DuxPaths {
            root: root.clone(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
        };
        std::fs::create_dir_all(&paths.worktrees_root).unwrap();
        drop(SessionStore::open(&paths.sessions_db_path).unwrap());
        let project = sample_project("p1", repo.to_str().unwrap());
        Self {
            _tmp: tmp,
            repo,
            paths,
            project,
        }
    }

    fn store(&self) -> SessionStore {
        SessionStore::open_live(&self.paths.sessions_db_path).unwrap()
    }

    /// Runs `request` as the create job does, answering the agent it made, or
    /// `None` when the create failed.
    fn create(&self, request: CreateAgentRequest) -> Option<AgentSession> {
        self.run(request).into_iter().find_map(|event| match event {
            WorkerEvent::AgentLaunchReady(ready) => Some(ready.request.session.clone()),
            _ => None,
        })
    }

    /// Runs `request` as the create job does, answering every event it sent.
    fn run(&self, request: CreateAgentRequest) -> Vec<WorkerEvent> {
        let (tx, rx) = mpsc::channel();
        crate::agent_job::run_create_agent_job(
            request,
            self.paths.clone(),
            &crate::test_provider::harmless_config(),
            &tx,
            (80, 24),
            "op".to_string(),
            crate::term_identity::TerminalIdentity::default(),
            crate::agent_job::CreateJobRegistries::default(),
            crate::model::ConversationStart::Fresh,
        );
        rx.try_iter().collect()
    }

    fn new_agent_request(&self, name: &str) -> CreateAgentRequest {
        CreateAgentRequest::NewProject {
            project: self.project.clone(),
            custom_name: Some(name.to_string()),
            use_existing_branch: false,
            pull_before_create: false,
            copy_uncommitted_changes: false,
            cloned: None,
        }
    }

    fn new_agent(&self, name: &str) -> Option<AgentSession> {
        self.create(self.new_agent_request(name))
    }
}

/// One `worktree_records` row, as the columns these tests read.
#[derive(Debug, PartialEq)]
struct Worktree {
    id: i64,
    origin: String,
    recorded_how: String,
    path: String,
    path_in_root: Option<String>,
    branch_first: Option<String>,
    branch_origin: Option<String>,
    state: String,
    made: bool,
    identity: bool,
}

fn worktrees(store: &SessionStore) -> Vec<Worktree> {
    let mut stmt = store
        .conn
        .prepare(
            "select id, origin, recorded_how, path, path_in_root, branch_first, branch_origin, \
             state, made_at is not null, dev is not null from worktree_records order by id",
        )
        .unwrap();
    stmt.query_map([], |row| {
        Ok(Worktree {
            id: row.get(0)?,
            origin: row.get(1)?,
            recorded_how: row.get(2)?,
            path: row.get(3)?,
            path_in_root: row.get(4)?,
            branch_first: row.get(5)?,
            branch_origin: row.get(6)?,
            state: row.get(7)?,
            made: row.get(8)?,
            identity: row.get(9)?,
        })
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

/// Each agent record's id, worktree record and whether it is deleted, in order.
fn agents(store: &SessionStore) -> Vec<(String, Option<i64>, bool)> {
    let mut stmt = store
        .conn
        .prepare(
            "select agent_id, worktree_id, deleted_at is not null from agent_records order by seq",
        )
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn managed_path(session: &AgentSession) -> String {
    session
        .workspace
        .as_managed()
        .unwrap()
        .worktree_path
        .clone()
}

/// A create records the worktree dux makes, at the path git names it, under
/// dux's worktrees folder, with when it was made and the folder's identity;
/// the agent's record names it in the create's own transaction.
#[test]
fn a_created_worktree_is_recorded_and_its_agent_links_to_it() {
    let fx = Fixture::new();
    let session = fx.new_agent("otter").expect("the create made the agent");
    let store = fx.store();

    store.create_session(&session).unwrap();

    let [made] = worktrees(&store).try_into().expect("one worktree record");
    assert_eq!(
        made,
        Worktree {
            id: made.id,
            origin: "created".to_string(),
            recorded_how: "at_create".to_string(),
            path: managed_path(&session),
            path_in_root: Some("p1-name/otter".to_string()),
            branch_first: Some("otter".to_string()),
            branch_origin: Some("created".to_string()),
            state: "present".to_string(),
            made: true,
            identity: true,
        }
    );
    assert_eq!(agents(&store), [(session.id.clone(), Some(made.id), false)]);
}

/// A create whose worktree record cannot be written makes no worktree, tells the
/// person why and what to do, and writes every cause to dux.log.
#[test]
fn a_create_whose_worktree_record_cannot_be_written_makes_no_worktree() {
    let fx = Fixture::new();
    fx.store().run_sql_for_tests(
        "create trigger refuse before insert on worktree_records \
         begin select raise(abort, 'records refused'); end;",
    );

    let (events, logged) =
        crate::logger::capture_for_test(|| fx.run(fx.new_agent_request("otter")));

    let told: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            WorkerEvent::CreateAgentFailed { message, .. } => Some(message.to_string()),
            _ => None,
        })
        .collect();
    let [told] = told.try_into().expect("one failure");
    assert!(
        told.contains("could not write down the new worktree in its database")
            && told.contains("try again."),
        "{told}"
    );
    assert!(
        logged.iter().any(|line| line.contains("records refused")),
        "{logged:?}"
    );

    assert!(!fx.paths.worktrees_root.join("p1-name/otter").exists());
    assert!(
        crate::git::branch_exists(&fx.repo, "otter").is_none(),
        "no branch was made either"
    );
}

/// An agent started in a worktree dux made and kept after deleting its agent
/// shares that worktree's one record: one worktree, two agents.
#[test]
fn an_agent_adopted_into_a_kept_worktree_shares_its_record() {
    let fx = Fixture::new();
    let first = fx.new_agent("otter").unwrap();
    let store = fx.store();
    store.create_session(&first).unwrap();
    store.delete_session(&first.id).unwrap();

    let second = fx
        .create(CreateAgentRequest::ExistingManagedWorktree {
            project: fx.project.clone(),
            worktree_path: PathBuf::from(managed_path(&first)),
            branch_name: "otter".to_string(),
            custom_name: None,
        })
        .expect("the adopt made the agent");
    store.create_session(&second).unwrap();

    let [kept] = worktrees(&store).try_into().expect("one worktree record");
    assert_eq!(
        (kept.origin.as_str(), kept.state.as_str()),
        ("created", "present")
    );
    assert_eq!(
        agents(&store),
        [
            (first.id.clone(), Some(kept.id), true),
            (second.id.clone(), Some(kept.id), false)
        ]
    );
}

/// The adopt picker listed a kept worktree as dux's, and the person swapped it for one of
/// their own before the create ran: the create asks again who made it, refuses with a
/// sentence, and starts no agent.
#[test]
fn an_adopt_refuses_a_worktree_swapped_for_the_persons_since_the_listing() {
    let fx = Fixture::new();
    let first = fx.new_agent("otter").unwrap();
    let store = fx.store();
    store.create_session(&first).unwrap();
    store.delete_session(&first.id).unwrap();
    let kept = PathBuf::from(managed_path(&first));
    let listed = crate::project_browser::classify_project_worktrees(
        &fx.project,
        &fx.paths,
        &[],
        &[],
        crate::git::list_worktrees(&fx.repo).unwrap(),
    );
    assert!(
        listed
            .iter()
            .any(|entry| entry.path == kept && entry.made_by == crate::worker::WorktreeMaker::Dux),
        "{listed:?}"
    );
    git(
        &fx.repo,
        &["worktree", "remove", "--force", kept.to_str().unwrap()],
    );
    git(
        &fx.repo,
        &["worktree", "add", "-b", "mine", kept.to_str().unwrap()],
    );

    let events = fx.run(CreateAgentRequest::ExistingManagedWorktree {
        project: fx.project.clone(),
        worktree_path: kept.clone(),
        branch_name: "otter".to_string(),
        custom_name: None,
    });

    assert!(
        !events
            .iter()
            .any(|event| matches!(event, WorkerEvent::AgentLaunchReady(_))),
        "no agent is started"
    );
    let said = events
        .iter()
        .find_map(|event| match event {
            WorkerEvent::CreateAgentFailed { message, .. } => Some(message.message().to_string()),
            _ => None,
        })
        .expect("the create says why it refused");
    assert!(
        said.contains("dux cannot tell who made the one there now"),
        "{said}"
    );
    assert!(
        kept.join(".git").exists(),
        "the person's worktree is left as it was"
    );
}

/// The person's own worktree at a path outside dux's worktrees folder where dux's record says
/// its own worktree is, which the person swapped in between two looks, is one dux cannot tell
/// who made until a look reads the folder there as another; then an agent started in it gets
/// a record of its own, dux's record is gone, and the worktree stays the person's.
#[test]
fn an_agent_in_the_persons_worktree_where_duxs_was_gets_its_own_record() {
    let fx = Fixture::new();
    let theirs = fx.repo.parent().unwrap().join("theirs");
    let store = fx.store();
    let claim = store
        .claim_worktree_record(&crate::storage::NewWorktreeRecord {
            project: crate::storage::RecordProject {
                id: "p1",
                name: None,
                path: fx.repo.to_str(),
            },
            path: theirs.to_str().unwrap(),
            path_in_root: None,
            branch: Some("duxs"),
            branch_origin: Some(crate::storage::WorktreeBranchOrigin::Created),
        })
        .unwrap();
    git(
        &fx.repo,
        &["worktree", "add", "-b", "duxs", theirs.to_str().unwrap()],
    );
    let made = theirs.canonicalize().unwrap();
    store
        .worktree_record_made(
            claim,
            made.to_str().unwrap(),
            crate::leftover_folders::folder_identity(&made).unwrap(),
            None,
        )
        .unwrap();
    git(
        &fx.repo,
        &["worktree", "remove", "--force", theirs.to_str().unwrap()],
    );
    git(
        &fx.repo,
        &["worktree", "add", "-b", "mine", theirs.to_str().unwrap()],
    );
    let external = || CreateAgentRequest::ExternalWorktree {
        project: fx.project.clone(),
        worktree_path: theirs.clone(),
        branch_name: "mine".to_string(),
        custom_name: Some("mine".to_string()),
        agents: Vec::new(),
        projects: Vec::new(),
    };
    assert!(fx.create(external()).is_none(), "dux cannot tell yet");
    crate::worktree_manager::look_at_records(
        &fx.paths.sessions_db_path,
        &fx.project,
        &crate::worktree_ops::WorktreeOps::new(),
    );

    let agent = fx
        .create(CreateAgentRequest::ExternalWorktree {
            project: fx.project.clone(),
            worktree_path: theirs.clone(),
            branch_name: "mine".to_string(),
            custom_name: Some("mine".to_string()),
            agents: Vec::new(),
            projects: Vec::new(),
        })
        .expect("the agent started in the person's worktree");
    store.create_session(&agent).unwrap();

    let [duxs, imported] = worktrees(&store).try_into().expect("two worktree records");
    assert_eq!(
        (duxs.origin.as_str(), duxs.state.as_str()),
        ("created", "gone")
    );
    assert_eq!(
        (imported.origin.as_str(), imported.state.as_str()),
        ("imported", "present")
    );
    assert_eq!(
        agents(&store),
        [(agent.id.clone(), Some(imported.id), false)]
    );
}

/// An agent started in the person's own worktree records it as imported; a
/// second agent there after the first is deleted shares that record, and the
/// worktree stays the person's.
#[test]
fn agents_in_the_persons_worktree_share_one_imported_record() {
    let fx = Fixture::new();
    let theirs = fx.repo.parent().unwrap().join("theirs");
    git(
        &fx.repo,
        &["worktree", "add", "-b", "mine", theirs.to_str().unwrap()],
    );
    let start = |name: &str| {
        fx.create(CreateAgentRequest::ExternalWorktree {
            project: fx.project.clone(),
            worktree_path: theirs.clone(),
            branch_name: "mine".to_string(),
            custom_name: Some(name.to_string()),
            agents: Vec::new(),
            projects: Vec::new(),
        })
        .expect("the agent started in the person's worktree")
    };
    let store = fx.store();
    let first = start("first");
    store.create_session(&first).unwrap();
    store.delete_session(&first.id).unwrap();
    let second = start("second");
    store.create_session(&second).unwrap();

    let [imported] = worktrees(&store).try_into().expect("one worktree record");
    assert_eq!(
        (
            imported.origin.as_str(),
            imported.recorded_how.as_str(),
            imported.state.as_str()
        ),
        ("imported", "at_import", "present")
    );
    assert_eq!(
        agents(&store),
        [
            (first.id.clone(), Some(imported.id), true),
            (second.id.clone(), Some(imported.id), false)
        ]
    );
    assert!(theirs.is_dir());
}

/// A create whose agent row the database refuses leaves the worktree it made
/// recorded as present, which is true, and no agent record.
#[test]
fn a_create_whose_agent_cannot_be_saved_leaves_its_worktree_recorded_present() {
    let fx = Fixture::new();
    let session = fx.new_agent("otter").unwrap();
    let store = fx.store();
    store.run_sql_for_tests(
        "create trigger refuse before insert on agent_sessions \
         begin select raise(abort, 'disk full'); end;",
    );

    assert!(store.create_session(&session).is_err());

    let [made] = worktrees(&store).try_into().expect("one worktree record");
    assert_eq!(made.state, "present");
    assert_eq!(agents(&store), []);
}

/// The record of a worktree of the repository at `repo` at `path`, on `branch`.
fn on<'a>(
    repo: &'a Path,
    path: &'a Path,
    branch: &'a str,
) -> crate::storage::NewWorktreeRecord<'a> {
    crate::storage::NewWorktreeRecord {
        project: crate::storage::RecordProject {
            id: "p1",
            name: None,
            path: repo.to_str(),
        },
        path: path.to_str().unwrap(),
        path_in_root: None,
        branch: Some(branch),
        branch_origin: None,
    }
}

/// A create that stopped between its claim and git's answer leaves a record still
/// creating, which the next start settles as never made, since dux cannot show it made
/// anything: a worktree git lists at its path that no other record names, on whatever
/// branch, gets a record of unknown origin; one whose folder is gone, a bare folder and
/// nothing get none, and a kept worktree another record names keeps that record untouched.
#[test]
fn a_start_settles_a_create_that_never_said_how_it_ended() {
    let (mut engine, tmp) = crate::engine::test_support::test_engine();
    let repo = repo(tmp.path());
    let worktree = |name: &str, branch: &str| {
        let path = tmp.path().join("worktrees").join(name);
        git(
            &repo,
            &["worktree", "add", "-b", branch, path.to_str().unwrap()],
        );
        path
    };
    let made = worktree("made", "made");
    let bare = tmp.path().join("worktrees/bare");
    std::fs::create_dir_all(&bare).unwrap();
    let missing = tmp.path().join("worktrees/missing");
    let went = worktree("went", "went");
    std::fs::remove_dir_all(&went).unwrap();
    let other = worktree("other", "theirs");
    let kept = worktree("kept", "kept");
    let kept_id = engine
        .session_store
        .record_worktree(
            &on(&repo, &kept, "kept"),
            crate::storage::WorktreeOrigin::Created,
            crate::storage::WorktreeRecordedHow::AtCreate,
        )
        .unwrap();
    let kept_before = whole_record(&engine.session_store, kept_id.0);
    let claims: Vec<_> = [
        (&made, "made"),
        (&bare, "bare"),
        (&missing, "missing"),
        (&went, "went"),
        (&other, "mine"),
        (&kept, "kept"),
    ]
    .into_iter()
    .map(|(path, branch)| {
        engine
            .session_store
            .claim_worktree_record(&on(&repo, path, branch))
            .unwrap()
    })
    .collect();

    engine.normalize_restored_sessions();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while engine.start_folders_wait_for_tests() {
        assert!(
            std::time::Instant::now() < deadline,
            "the start never settled them"
        );
        engine.poll_start_folders();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    for id in claims {
        let (state, made_at): (String, Option<String>) = engine
            .session_store
            .conn
            .query_row(
                "select state, made_at from worktree_records where id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((state.as_str(), made_at), ("not_made", None), "{id:?}");
    }
    assert_eq!(whole_record(&engine.session_store, kept_id.0), kept_before);
    let mut unknown = worktrees(&engine.session_store)
        .into_iter()
        .filter(|record| record.origin == "unknown")
        .map(|record| {
            (
                record.recorded_how,
                record.state,
                record.branch_first,
                PathBuf::from(record.path),
            )
        })
        .collect::<Vec<_>>();
    unknown.sort();
    assert_eq!(
        unknown,
        [
            (
                "found_at_claim".to_string(),
                "present".to_string(),
                Some("made".to_string()),
                made.canonicalize().unwrap()
            ),
            (
                "found_at_claim".to_string(),
                "present".to_string(),
                Some("theirs".to_string()),
                other.canonicalize().unwrap()
            ),
        ]
    );
}

/// Every column of record `id`, to hold that nothing changed it.
fn whole_record(store: &SessionStore, id: i64) -> Vec<rusqlite::types::Value> {
    store
        .conn
        .query_row(
            "select * from worktree_records where id = ?1",
            params![id],
            |row| {
                (0..row.as_ref().column_count())
                    .map(|at| row.get(at))
                    .collect()
            },
        )
        .unwrap()
}

/// A create git refuses because the kept worktree of a deleted agent is at its path made
/// nothing: its claim says so, and the kept worktree's record is left as it was.
#[test]
fn a_create_git_refuses_over_a_kept_worktree_leaves_the_kept_record_alone() {
    let fx = Fixture::new();
    let first = fx.new_agent("otter").unwrap();
    let store = fx.store();
    store.create_session(&first).unwrap();
    store.delete_session(&first.id).unwrap();
    let [kept] = worktrees(&store).try_into().expect("one worktree record");
    let kept_before = whole_record(&store, kept.id);

    let again =
        crate::agent_job::make_existing_branch_worktree_for_tests(&fx.paths, &fx.project, "otter");

    assert!(
        again.is_err(),
        "git made a second worktree at the kept one's path"
    );
    let [still, refused] = worktrees(&store).try_into().expect("two worktree records");
    assert_eq!(still.id, kept.id);
    assert_eq!(whole_record(&store, kept.id), kept_before);
    assert_eq!(
        (refused.state.as_str(), refused.made),
        ("not_made", false),
        "{refused:?}"
    );
}

/// With dux's worktrees folder a link to another disk, a create whose write that git made
/// the worktree failed is found again by the agent it saves: one worktree, one live record,
/// which holds its place under the worktrees folder.
#[test]
fn a_claim_under_a_linked_worktrees_folder_is_found_again_by_its_agent() {
    let fx = Fixture::with_linked_worktrees_folder();
    fx.store().run_sql_for_tests(
        "create trigger refuse_made before update of state on worktree_records \
         when new.state = 'present' begin select raise(abort, 'made refused'); end;",
    );
    let session = fx.new_agent("otter").expect("the create made the agent");
    let store = fx.store();
    store.run_sql_for_tests("drop trigger refuse_made");

    store.create_session(&session).unwrap();

    let [made] = worktrees(&store).try_into().expect("one worktree record");
    assert_eq!(
        (made.state.as_str(), made.path_in_root.as_deref()),
        ("present", Some("p1-name/otter"))
    );
    assert_eq!(agents(&store), [(session.id.clone(), Some(made.id), false)]);
}

/// An agent started in the person's own worktree shares its imported record and never
/// takes a create's claim left at that path, which stays the claim it was.
#[test]
fn an_agent_in_the_persons_worktree_never_takes_a_claim_at_its_path() {
    let fx = Fixture::new();
    let theirs = fx.repo.parent().unwrap().join("theirs");
    git(
        &fx.repo,
        &["worktree", "add", "-b", "mine", theirs.to_str().unwrap()],
    );
    let start = |name: &str| {
        fx.create(CreateAgentRequest::ExternalWorktree {
            project: fx.project.clone(),
            worktree_path: theirs.clone(),
            branch_name: "mine".to_string(),
            custom_name: Some(name.to_string()),
            agents: Vec::new(),
            projects: Vec::new(),
        })
        .expect("the agent started in the person's worktree")
    };
    let store = fx.store();
    let first = start("first");
    store.create_session(&first).unwrap();
    store.delete_session(&first.id).unwrap();
    let path = first
        .workspace
        .project_worktree()
        .unwrap()
        .worktree_path
        .to_string();
    let claim = store
        .claim_worktree_record(&crate::storage::NewWorktreeRecord {
            project: crate::storage::RecordProject {
                id: "p1",
                name: None,
                path: fx.repo.to_str(),
            },
            path: &path,
            path_in_root: None,
            branch: Some("mine"),
            branch_origin: None,
        })
        .unwrap();

    let second = start("second");
    store.create_session(&second).unwrap();

    let [imported, claimed] = worktrees(&store).try_into().expect("two worktree records");
    assert_eq!(
        (imported.origin.as_str(), imported.state.as_str()),
        ("imported", "present")
    );
    assert_eq!(
        store.worktree_record_state_for_tests(claim),
        ("creating".to_string(), None)
    );
    assert_eq!(claimed.origin, "created");
    assert_eq!(
        agents(&store),
        [
            (first.id.clone(), Some(imported.id), true),
            (second.id.clone(), Some(imported.id), false)
        ]
    );
}

/// A failed create's rollback settles its own claim, never an older record that
/// names the same path.
#[test]
fn a_rollback_settles_its_own_claim_and_no_older_record_at_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
    let new = crate::storage::NewWorktreeRecord {
        project: crate::storage::RecordProject {
            id: "p1",
            name: None,
            path: None,
        },
        path: "/w/otter",
        path_in_root: None,
        branch: Some("otter"),
        branch_origin: None,
    };
    let older = store
        .record_worktree(
            &new,
            crate::storage::WorktreeOrigin::Created,
            crate::storage::WorktreeRecordedHow::AtCreate,
        )
        .unwrap();
    let claim = store.claim_worktree_record(&new).unwrap();

    store
        .worktree_record_rolled_back(claim, crate::storage::WorktreeLook::Missing, None)
        .unwrap();

    assert_eq!(
        store.worktree_record_state_for_tests(older),
        ("present".to_string(), None)
    );
    assert_eq!(
        store.worktree_record_state_for_tests(claim),
        ("removed".to_string(), Some("create_rollback".to_string()))
    );
}

/// A start's question about a claim an earlier run left creating, which git answers after a
/// new create at the same path made its worktree but before that create wrote so, never
/// ends the new create's claim: the new one is the live record, and the old one says
/// nothing was made.
#[test]
fn a_start_never_settles_a_worktree_a_later_create_made() {
    let fx = Fixture::new();
    let path = fx.paths.worktrees_root.join("p1-name/otter");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let store = fx.store();
    let old = store
        .claim_worktree_record(&on(&fx.repo, &path, "otter"))
        .unwrap();
    let new = store
        .claim_worktree_record(&on(&fx.repo, &path, "otter"))
        .unwrap();
    git(
        &fx.repo,
        &["worktree", "add", "-b", "otter", path.to_str().unwrap()],
    );

    let look = crate::agent_job::look_at_claim(&fx.repo, &path).expect("git answered");
    store.settle_claimed_worktree(old, &look).unwrap();
    store
        .worktree_record_made(
            new,
            path.canonicalize().unwrap().to_str().unwrap(),
            None,
            None,
        )
        .unwrap();

    let states: Vec<_> = worktrees(&store)
        .into_iter()
        .map(|record| (record.id, record.origin, record.state))
        .collect();
    assert_eq!(
        states,
        [
            (old.0, "created".to_string(), "not_made".to_string()),
            (new.0, "created".to_string(), "present".to_string()),
        ]
    );
}

/// The worktree git made for a create whose next step failed, left on no branch, is not
/// recorded as one dux made: the claim says nothing was made, and the worktree that is
/// there gets a record of unknown origin.
#[test]
fn a_worktree_git_made_before_the_create_failed_gets_a_record_of_unknown_origin() {
    let fx = Fixture::new();
    git(&fx.repo, &["update-ref", "refs/heads/--busy", "HEAD"]);
    let elsewhere = fx.repo.parent().unwrap().join("elsewhere");
    git(
        &fx.repo,
        &["worktree", "add", "--detach", elsewhere.to_str().unwrap()],
    );
    git(&elsewhere, &["switch", "--", "--busy"]);

    let failed =
        crate::agent_job::make_existing_branch_worktree_for_tests(&fx.paths, &fx.project, "--busy");

    assert!(
        failed.is_err(),
        "git switched to a branch checked out elsewhere"
    );
    let made = fx.paths.worktrees_root.join("p1-name/--busy");
    let listed = crate::git::listed_worktree_at(&fx.repo, &made).unwrap();
    assert!(
        listed.is_some(),
        "git kept no worktree for this test to hold"
    );
    let records: Vec<_> = worktrees(&fx.store())
        .into_iter()
        .map(|record| {
            (
                record.origin,
                record.recorded_how,
                record.state,
                record.made,
            )
        })
        .collect();
    assert_eq!(
        records,
        [
            (
                "created".to_string(),
                "at_create".to_string(),
                "not_made".to_string(),
                false
            ),
            (
                "unknown".to_string(),
                "found_at_claim".to_string(),
                "present".to_string(),
                false
            ),
        ]
    );
}

/// A create git refuses because a worktree kept from before dux kept records is at its
/// path, on the very branch the create asked for, made nothing dux can show: the claim
/// says so, and the kept worktree gets a record of unknown origin.
#[test]
fn a_create_over_a_worktree_no_record_names_records_it_of_unknown_origin() {
    let fx = Fixture::new();
    let kept = fx.paths.worktrees_root.join("p1-name/otter");
    std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
    git(
        &fx.repo,
        &["worktree", "add", "-b", "otter", kept.to_str().unwrap()],
    );

    let again =
        crate::agent_job::make_existing_branch_worktree_for_tests(&fx.paths, &fx.project, "otter");

    assert!(
        again.is_err(),
        "git made a second worktree at the kept one's path"
    );
    let records: Vec<_> = worktrees(&fx.store())
        .into_iter()
        .map(|record| (record.origin, record.state, PathBuf::from(record.path)))
        .collect();
    assert_eq!(
        records,
        [
            ("created".to_string(), "not_made".to_string(), kept.clone()),
            (
                "unknown".to_string(),
                "present".to_string(),
                kept.canonicalize().unwrap()
            ),
        ]
    );
}
