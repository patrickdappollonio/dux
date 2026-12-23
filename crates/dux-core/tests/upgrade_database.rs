//! Upgrade survival for `sessions.sqlite3`: a database an older dux created must
//! open, and every row in it must still be there and still say the same thing.
//!
//! There is deliberately no schema version marker and no migration ledger. The
//! whole strategy is `create table if not exists` plus additive
//! `alter table ... add column` (via the internal `ensure_column`), run on EVERY
//! `SessionStore::open`. That makes these the properties worth pinning:
//!
//! - opening an old database succeeds rather than erroring on a missing column;
//! - tables added since are created empty and immediately usable (`changes_rev`,
//!   `agent_tabs` and `app_state` for every era below; `session_prs` and
//!   `projects` too for a database from the very first release);
//! - columns added since arrive at their documented default, and the one-time
//!   backfills (`title`, `initial_branch`, `sort_order`) run;
//! - a column whose default encodes a SAFETY decision arrives at that default:
//!   `branch_provenance` is `'created'` for every pre-existing row, which keeps
//!   the branch cleanup those agents have always had (their true provenance is
//!   unknowable, and defaulting the other way would silently strand a branch
//!   per deleted agent);
//! - none of it is destructive on the second open, because `open` is what every
//!   startup AND every background project-persistence does.
//!
//! What these tests CANNOT cover is a downgrade: running an OLDER dux binary
//! against a database this build has migrated. That needs two binaries and only
//! one exists in a checkout. The relevant mitigating property IS testable and is
//! tested here: every column added is nullable or has a default, so an older
//! binary's `INSERT` (which names none of them) still satisfies the schema.
//!
//! The one downgrade consequence worth writing down, because it is a READ and
//! no test can catch it here: a binary older than standalone agents does not
//! know the `workspace_kind` column, so it reads a folder row as an ordinary
//! managed one. Such a row stores empty text in every git column and an empty
//! project id, so it surfaces as an agent in a phantom project group with no
//! branch, no worktree and nothing the branch features can act on. It is
//! records-only: the user's folder is untouched, and re-running a current dux
//! reads the row correctly again.
//!
//! The two fixtures below are TRANSCRIBED from the real history rather than
//! invented, because an invented "old" schema tests a user who never existed and
//! quietly leaves the shipped one untested. They are the first public release
//! (`agent_sessions` alone) and the commit that introduced `projects`.

use chrono::Utc;
use dux_core::model::{
    AgentPr, AgentSession, AgentTab, AgentWorkspace, FolderWorkspace, PrInfo, PrPrefs,
    ProviderKind, SessionStatus,
};
use dux_core::pr_list::PrSortMode;
use dux_core::storage::SessionStore;
use rusqlite::Connection;

/// `sessions.sqlite3` exactly as the FIRST public dux created it (`ed917a4`,
/// "First upload"): ONE table, and it already carried `title` and `project_path`.
/// There was no `projects` table at all, and no `session_prs`, `agent_tabs`,
/// `changes_rev` or `app_state`.
///
/// Transcribed from that commit's `migrate()` rather than invented. An earlier
/// version of this file used a hand-written "old schema" that dropped `title` and
/// `project_path` and paired `agent_sessions` with a stripped `projects` table,
/// which is a database no dux version ever wrote: several of its assertions
/// therefore described a user who cannot exist.
const FIRST_RELEASE_SCHEMA: &str = r"
create table agent_sessions (
    id text primary key,
    project_id text not null,
    provider text not null,
    source_branch text not null,
    branch_name text not null,
    worktree_path text not null,
    title text,
    project_path text,
    status text not null,
    created_at text not null,
    updated_at text not null
);
";

/// `sessions.sqlite3` as of `a4f628b` ("Move project state out of config"), the
/// commit that introduced the `projects` table. It arrived ALREADY carrying
/// `name`, `default_provider`, `leading_branch` and `sort_order`, so a real
/// database of this era has all four; only the project columns added after it
/// (`auto_reopen_agents`, `startup_command`, `env`) are missing. `agent_sessions`
/// picked up `started_providers` in the same commit, and `session_prs` appeared
/// with it.
///
/// This is the "old database" the bulk of these tests run against, because it is
/// the last shape that predates everything the current migrations add
/// (`initial_branch`, session `sort_order`, `desired_running`,
/// `auto_reopen_enabled`, `last_focused_tab`, `agent_tabs`, `changes_rev`,
/// `app_state`).
///
/// One deliberate, immaterial difference from a real database of that era: the
/// columns that commit added through `ensure_column` (`agent_sessions.started_providers`,
/// `session_prs.title` and `.url`) are spelled INLINE here, where a real file got
/// them as trailing `alter table ... add column`s and so holds them LAST. Only the
/// physical column order differs, and every query in `storage.rs` names its columns,
/// so nothing under test can see it.
const PROJECTS_ERA_SCHEMA: &str = r"
create table agent_sessions (
    id text primary key,
    project_id text not null,
    provider text not null,
    source_branch text not null,
    branch_name text not null,
    worktree_path text not null,
    title text,
    project_path text,
    started_providers text not null default '[]',
    status text not null,
    created_at text not null,
    updated_at text not null
);
create table projects (
    id text primary key,
    path text not null unique,
    name text,
    default_provider text,
    leading_branch text,
    sort_order integer not null default 0,
    created_at text not null,
    updated_at text not null
);
create table session_prs (
    session_id text not null,
    pr_number integer not null,
    host text not null default 'github.com',
    owner_repo text not null,
    state text not null default 'OPEN',
    title text not null default '',
    url text not null default '',
    primary key (session_id, pr_number),
    foreign key (session_id) references agent_sessions(id) on delete cascade
);
";

/// The three session rows both eras share, written with raw SQL naming only the
/// columns that existed then. `sess-1` carries a hand-set `title` (a renamed
/// agent), the other two leave it NULL (auto-named agents), which is what makes
/// the one-time title freeze observable in both directions.
const SESSION_ROWS: &str = r"
insert into agent_sessions
  (id, project_id, provider, source_branch, branch_name, worktree_path, title, project_path, status, created_at, updated_at)
values
  ('sess-1', 'proj-widget', 'claude', 'main', 'dux/lively-otter',
   '/home/ada/.config/dux/worktrees/lively-otter', 'Lively otter', '/home/ada/code/widget',
   'active', '2024-01-01T00:00:00Z', '2024-01-05T00:00:00Z'),
  ('sess-2', 'proj-widget', 'codex', 'main', 'dux/brave-ferret',
   '/home/ada/.config/dux/worktrees/brave-ferret', null, '/home/ada/code/widget',
   'detached', '2024-01-02T00:00:00Z', '2024-01-04T00:00:00Z'),
  ('sess-3', 'proj-gadget', 'opencode', 'develop', 'dux/quiet-moose',
   '/home/ada/.config/dux/worktrees/quiet-moose', null, '/home/ada/code/gadget',
   'active', '2024-01-03T00:00:00Z', '2024-01-06T00:00:00Z');
";

/// A database from the very first release: `agent_sessions` and nothing else.
/// This is the shape a genuine early adopter still has, and until now nothing
/// tested it.
fn first_release_database() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("sessions.sqlite3");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(FIRST_RELEASE_SCHEMA)
        .expect("first-release schema");
    conn.execute_batch(SESSION_ROWS).expect("seed sessions");
    drop(conn);
    (tmp, path)
}

/// A database from the era the `projects` table arrived: two projects (one the
/// user had customized, one left bare) and three sessions.
fn old_database() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("sessions.sqlite3");
    let conn = Connection::open(&path).expect("open");
    conn.execute_batch(PROJECTS_ERA_SCHEMA)
        .expect("projects-era schema");
    conn.execute_batch(
        r"
        insert into projects (id, path, name, default_provider, leading_branch, sort_order, created_at, updated_at)
        values
          ('proj-widget', '/home/ada/code/widget', 'widget', 'codex', 'trunk', 0,
           '2024-01-01T00:00:00Z', '2024-01-02T00:00:00Z'),
          ('proj-gadget', '/home/ada/code/gadget', null, null, null, 1,
           '2024-01-01T00:00:00Z', '2024-01-03T00:00:00Z');
        ",
    )
    .expect("seed projects");
    conn.execute_batch(SESSION_ROWS).expect("seed sessions");
    conn.execute(
        "update agent_sessions set started_providers = '[\"claude\"]' where id = 'sess-1'",
        [],
    )
    .expect("seed started_providers");
    drop(conn);
    (tmp, path)
}

fn session<'a>(sessions: &'a [AgentSession], id: &str) -> &'a AgentSession {
    sessions
        .iter()
        .find(|s| s.id == id)
        .unwrap_or_else(|| panic!("{id} vanished from the database"))
}

#[test]
fn an_old_database_opens_and_every_session_row_survives_intact() {
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("an old database must open");

    let sessions = store.load_sessions().expect("load sessions");
    assert_eq!(sessions.len(), 3, "{sessions:#?}");

    let one = session(&sessions, "sess-1");
    assert_eq!(
        one.project_id()
            .expect("an upgraded row is a managed agent"),
        "proj-widget"
    );
    assert_eq!(one.provider.as_str(), "claude");
    assert_eq!(
        one.source_branch()
            .expect("an upgraded row is a managed agent"),
        "main"
    );
    assert_eq!(
        one.branch_name()
            .expect("an upgraded row is a managed agent"),
        "dux/lively-otter"
    );
    assert_eq!(
        one.managed_worktree()
            .expect("an upgraded row is a managed agent"),
        "/home/ada/.config/dux/worktrees/lively-otter"
    );
    assert_eq!(one.status, SessionStatus::Active);
    assert_eq!(one.created_at.to_rfc3339(), "2024-01-01T00:00:00+00:00");
    assert_eq!(one.updated_at.to_rfc3339(), "2024-01-05T00:00:00+00:00");

    // A non-default provider and a non-default status both come back as written.
    assert_eq!(session(&sessions, "sess-2").provider.as_str(), "codex");
    assert_eq!(session(&sessions, "sess-2").status, SessionStatus::Detached);
    assert_eq!(session(&sessions, "sess-3").provider.as_str(), "opencode");
    assert_eq!(
        session(&sessions, "sess-3")
            .source_branch()
            .expect("an upgraded row is a managed agent"),
        "develop"
    );
}

#[test]
fn a_first_release_database_with_no_projects_table_at_all_opens_and_keeps_its_sessions() {
    // The first-release shape: `agent_sessions` alone.
    // Every other table in the current schema has to be CREATED, not merely
    // migrated, and the sessions have to come through with their project ids
    // intact even though there are no project rows to point at.
    let (_tmp, path) = first_release_database();
    let store = SessionStore::open(&path).expect("a first-release database must open");

    let sessions = store.load_sessions().expect("load sessions");
    assert_eq!(sessions.len(), 3, "{sessions:#?}");
    assert_eq!(
        session(&sessions, "sess-1")
            .project_id()
            .expect("an upgraded row is a managed agent"),
        "proj-widget"
    );
    assert_eq!(
        session(&sessions, "sess-1").project_path(),
        Some("/home/ada/code/widget"),
        "`project_path` existed in the first release and must survive"
    );
    assert_eq!(session(&sessions, "sess-3").provider.as_str(), "opencode");

    // The `projects` table did not exist, so it is created empty. A user of this
    // era gets their projects back from `config.toml`, not from SQLite.
    assert!(
        store.load_projects().expect("load projects").is_empty(),
        "the projects table must be created empty, not populated from thin air"
    );

    // Both one-time backfills still run against a table this old.
    for s in &sessions {
        assert_eq!(
            s.initial_branch().expect("managed test session"),
            s.branch_name().expect("managed test session"),
            "{}",
            s.id
        );
        // Rows written before provenance existed behave exactly as they always
        // did: dux still cleans their branches up on delete.
        assert_eq!(
            s.branch_provenance().expect("managed test session"),
            dux_core::model::BranchProvenance::CreatedByDux,
            "{}",
            s.id
        );
    }
    assert_eq!(
        session(&sessions, "sess-1").title.as_deref(),
        Some("Lively otter"),
        "a name set in the first release must not be overwritten on upgrade"
    );
    assert_eq!(
        session(&sessions, "sess-2").title.as_deref(),
        Some("dux/brave-ferret")
    );

    // ...and the sort-order backfill numbers them, rather than leaving the whole
    // table at the default 0.
    assert_eq!(
        persisted_sort_orders(&path),
        vec![
            ("sess-3".to_string(), 0),
            ("sess-1".to_string(), 1),
            ("sess-2".to_string(), 2),
        ]
    );

    // The tables added since are usable straight away.
    assert_eq!(store.last_seen_version().expect("app state"), None);
    // Opening an old database migrates every agent's first tab into a real
    // `agent_tabs` row, so an upgraded workspace comes up with one tab each and
    // no extras.
    let tabs = store.load_agent_tabs().expect("tabs");
    assert_eq!(tabs.len(), store.load_sessions().expect("sessions").len());
    assert!(store.load_extra_agent_tabs().expect("extras").is_empty());
    assert!(store.load_agent_prs().expect("prs").is_empty());
    assert_eq!(store.next_changes_rev("sess-1").expect("rev"), 1);
}

#[test]
fn an_old_database_opens_and_every_project_row_survives_intact() {
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");

    let projects = store.load_projects().expect("load projects");
    assert_eq!(projects.len(), 2, "{projects:#?}");
    let paths: Vec<&str> = projects.iter().map(|p| p.path.as_str()).collect();
    assert!(paths.contains(&"/home/ada/code/widget"), "{paths:?}");
    assert!(paths.contains(&"/home/ada/code/gadget"), "{paths:?}");

    // The `projects` table arrived ALREADY carrying `name`, `default_provider`
    // and `leading_branch`, so a real database of this era can have them set, and
    // those values must survive the upgrade rather than being read as absent.
    let widget = projects
        .iter()
        .find(|p| p.id == "proj-widget")
        .expect("proj-widget");
    assert_eq!(widget.name.as_deref(), Some("widget"));
    assert_eq!(widget.default_provider.as_deref(), Some("codex"));
    assert_eq!(widget.leading_branch.as_deref(), Some("trunk"));

    // A project the user never customized: those same columns are NULL, which
    // must read as None rather than as an empty string.
    let gadget = projects
        .iter()
        .find(|p| p.id == "proj-gadget")
        .expect("proj-gadget");
    assert_eq!(gadget.name, None);
    assert_eq!(gadget.default_provider, None);
    assert_eq!(gadget.leading_branch, None);

    // Columns added AFTER that era: absent means None/empty, not an error and not
    // a wrong value.
    for project in &projects {
        assert_eq!(project.startup_command, None, "{}", project.id);
        assert_eq!(project.auto_reopen_agents, None, "{}", project.id);
        assert!(project.env.is_empty(), "{}", project.id);
    }

    // `created_at` was already stored and must not be re-stamped to now.
    let created = store.load_project_created_ats().expect("created ats");
    assert_eq!(
        created
            .get("proj-widget")
            .expect("proj-widget")
            .to_rfc3339(),
        "2024-01-01T00:00:00+00:00"
    );
}

#[test]
fn columns_added_since_arrive_at_their_documented_defaults() {
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");
    let sessions = store.load_sessions().expect("load");

    for s in &sessions {
        // `last_focused_tab` is a nullable addition postdating this era.
        assert_eq!(s.last_focused_tab, None, "{}", s.id);
        // Auto-reopen INTENT defaults off (nothing was running at upgrade time),
        // while auto-reopen PERMISSION defaults on. Getting these two backwards
        // would either relaunch every old agent at once or silently disable the
        // feature for everyone who upgrades.
        assert!(!s.desired_running, "{}", s.id);
        assert!(s.auto_reopen_enabled, "{}", s.id);
    }

    // `project_path` and `started_providers` are NOT additions relative to this
    // era: both already existed and both were written, so the upgrade has to read
    // them back rather than default them away.
    assert_eq!(
        session(&sessions, "sess-1").project_path(),
        Some("/home/ada/code/widget")
    );
    assert_eq!(
        session(&sessions, "sess-1").started_providers,
        vec!["claude".to_string()]
    );
    assert!(
        session(&sessions, "sess-2").started_providers.is_empty(),
        "the column default is an empty list"
    );
}

#[test]
fn the_one_time_backfills_run_on_the_first_open_after_the_upgrade() {
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");
    let sessions = store.load_sessions().expect("load");

    for s in &sessions {
        // `initial_branch` freezes the branch lineage. The true original is lost
        // to the old schema, so the current branch is the best available answer,
        // and it must not be left empty.
        assert_eq!(
            s.initial_branch().expect("managed test session"),
            s.branch_name().expect("managed test session"),
            "{}",
            s.id
        );
        // `branch_provenance` has no backfill at all: its column default is the
        // whole migration, and it must land on 'created'.
        assert_eq!(
            s.branch_provenance().expect("managed test session"),
            dux_core::model::BranchProvenance::CreatedByDux,
            "{}",
            s.id
        );
    }

    // The title freeze fills in the auto-named agents (`title IS NULL`) so their
    // displayed name can never drift with a later branch rename...
    assert_eq!(
        session(&sessions, "sess-2").title.as_deref(),
        Some("dux/brave-ferret")
    );
    assert_eq!(
        session(&sessions, "sess-3").title.as_deref(),
        Some("dux/quiet-moose")
    );
    // ...and leaves a title the user actually chose alone. `title` has existed
    // since the very first release, so a legacy row carrying a hand-set name is
    // the normal case, not an exotic one, and overwriting it with the branch name
    // would rename the agent behind the user's back on upgrade.
    assert_eq!(
        session(&sessions, "sess-1").title.as_deref(),
        Some("Lively otter"),
        "the freeze overwrote a name the user chose"
    );
}

/// Every `sort_order` in the database, keyed by session id. `load_sessions` does
/// not expose the column (nothing in `AgentSession` carries it), so the only way
/// to see what the backfill actually WROTE is to read it back with raw SQL.
fn persisted_sort_orders(path: &std::path::Path) -> Vec<(String, i64)> {
    let conn = Connection::open(path).expect("reopen for inspection");
    let mut stmt = conn
        .prepare("select id, sort_order from agent_sessions order by sort_order asc, id asc")
        .expect("prepare");
    stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })
    .expect("query")
    .collect::<rusqlite::Result<Vec<_>>>()
    .expect("rows")
}

#[test]
fn the_sort_order_backfill_preserves_the_order_the_user_last_saw() {
    // Before `sort_order` existed the list was ordered `updated_at DESC`. The
    // backfill has to reproduce exactly that as a GLOBAL 0..n sequence, or every
    // agent in the sidebar moves on the first launch after the upgrade.
    //
    // Asserting the ORDER `load_sessions` returns is not enough, and a version of
    // this test that stopped there was VACUOUS: that query's tiebreak is
    // `sort_order asc, updated_at desc`, so with every row left at the default 0
    // it reproduces the very same order and the test stayed green with the
    // backfill deleted outright. The persisted VALUES are the subject, so read
    // them back.
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");
    let sessions = store.load_sessions().expect("load");

    // sess-3 updated 2024-01-06, sess-1 2024-01-05, sess-2 2024-01-04.
    let order: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(order, vec!["sess-3", "sess-1", "sess-2"], "{sessions:#?}");

    let persisted = persisted_sort_orders(&path);
    assert_eq!(
        persisted,
        vec![
            ("sess-3".to_string(), 0),
            ("sess-1".to_string(), 1),
            ("sess-2".to_string(), 2),
        ],
        "the backfill must write a distinct position per session, not leave the default 0"
    );
    // Stated separately, because "all still 0" is the exact failure the old
    // assertion could not see.
    let mut values: Vec<i64> = persisted.iter().map(|(_, order)| *order).collect();
    values.sort_unstable();
    values.dedup();
    assert_eq!(
        values.len(),
        persisted.len(),
        "two sessions share a sort_order, so the order is decided by a tiebreak rather than by the backfill: {persisted:?}"
    );
}

#[test]
fn tables_added_since_are_created_empty_and_immediately_usable() {
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");

    // `app_state`: no row means "never seen a what's-new screen", which is what
    // makes the v0.7.0 screen show up for someone upgrading from v0.6.0.
    assert_eq!(store.last_seen_version().expect("read"), None);
    store.set_last_seen_version("v0.7.0").expect("write");
    assert_eq!(
        store.last_seen_version().expect("read back"),
        Some("v0.7.0".to_string())
    );

    // `agent_tabs`: the migration gave every old agent a real first-tab row,
    // pointed at by its session, and nothing extra.
    let sessions = store.load_sessions().expect("load sessions");
    let tabs = store.load_agent_tabs().expect("load tabs");
    assert_eq!(tabs.len(), sessions.len());
    for session in &sessions {
        assert!(
            tabs.iter()
                .any(|t| t.id == session.slot_tab_id && t.session_id == session.id),
            "every migrated agent points at a first tab of its own"
        );
        assert_ne!(
            session.slot_tab_id, session.id,
            "the migrated first tab gets a generated id"
        );
    }
    assert!(store.load_extra_agent_tabs().expect("extras").is_empty());
    store
        .insert_agent_tab(&AgentTab {
            id: "tab-x".to_string(),
            session_id: "sess-1".to_string(),
            provider: ProviderKind::new("codex"),
            sort_order: 1,
            created_at: Utc::now(),
        })
        .expect("insert tab");
    let extras = store.load_extra_agent_tabs().expect("load extras");
    assert_eq!(extras.len(), 1);
    assert_eq!(extras[0].session_id, "sess-1");

    // `changes_rev`: a fresh counter that starts handing out revisions.
    assert_eq!(store.next_changes_rev("sess-1").expect("rev"), 1);
    assert_eq!(store.next_changes_rev("sess-1").expect("rev"), 2);

    // `session_pull_requests`: the projects-era `session_prs` table was empty,
    // so nothing was imported, and it is writable.
    assert!(store.load_agent_prs().expect("load prs").is_empty());
    let found = AgentPr::found(
        &PrInfo {
            number: 42,
            title: "Make it faster".to_string(),
            host: "github.com".to_string(),
            owner_repo: "ada/widget".to_string(),
            url: "https://github.com/ada/widget/pull/42".to_string(),
            ..PrInfo::default()
        },
        Utc::now(),
    );
    store.upsert_agent_pr("sess-1", &found).expect("upsert pr");
    let prs = store.load_agent_prs().expect("load prs");
    assert_eq!(prs.get("sess-1").map(Vec::as_slice), Some(&[found][..]));

    // `session_pr_prefs`: empty, so an upgrading database has every agent's
    // detection on, and immediately usable.
    assert!(store.load_pr_prefs().expect("load prefs").is_empty());
    let prefs = PrPrefs {
        sort_mode: PrSortMode::Manual,
        hide_created_before: None,
    };
    store
        .replace_agent_prs("sess-1", &[], &prefs)
        .expect("write prefs");
    assert_eq!(
        store.load_pr_prefs().expect("load prefs").get("sess-1"),
        Some(&prefs)
    );
}

/// `after` is `before` as a reopen read it back, field by field.
fn assert_reopened_unchanged(before: &AgentSession, after: &AgentSession) {
    // Field-by-field: `AgentSession` has no `PartialEq`, and naming the
    // fields is the point anyway (a new field added without a thought about
    // reopen stability shows up here as a compile error, not a silent pass).
    assert_eq!(before.id, after.id);
    assert_eq!(
        before
            .project_id()
            .expect("an upgraded row is a managed agent"),
        after
            .project_id()
            .expect("an upgraded row is a managed agent")
    );
    assert_eq!(before.provider.as_str(), after.provider.as_str());
    assert_eq!(
        before
            .source_branch()
            .expect("an upgraded row is a managed agent"),
        after
            .source_branch()
            .expect("an upgraded row is a managed agent")
    );
    assert_eq!(
        before
            .branch_name()
            .expect("an upgraded row is a managed agent"),
        after
            .branch_name()
            .expect("an upgraded row is a managed agent")
    );
    assert_eq!(
        before
            .initial_branch()
            .expect("an upgraded row is a managed agent"),
        after
            .initial_branch()
            .expect("an upgraded row is a managed agent")
    );
    assert_eq!(
        before
            .managed_worktree()
            .expect("an upgraded row is a managed agent"),
        after
            .managed_worktree()
            .expect("an upgraded row is a managed agent")
    );
    assert_eq!(before.title, after.title);
    assert_eq!(before.project_path(), after.project_path());
    assert_eq!(before.started_providers, after.started_providers);
    assert_eq!(before.desired_running, after.desired_running);
    assert_eq!(before.auto_reopen_enabled, after.auto_reopen_enabled);
    assert_eq!(before.status, after.status);
    assert_eq!(before.created_at, after.created_at);
    assert_eq!(before.updated_at, after.updated_at);
    assert_eq!(before.last_focused_tab, after.last_focused_tab);
}

#[test]
fn old_state_survives_a_write_a_close_and_a_reopen() {
    let (_tmp, path) = old_database();

    // First run after the upgrade: migrate, then do a normal amount of work.
    let migrated = {
        let store = SessionStore::open(&path).expect("open");
        let mut sessions = store.load_sessions().expect("load");
        let mine = session(&sessions, "sess-2").clone();
        // A status change, the commonest write there is.
        store
            .upsert_session(&AgentSession {
                status: SessionStatus::Active,
                ..mine
            })
            .expect("upsert");
        store.set_last_seen_version("v0.7.0").expect("app state");
        store
            .set_desired_running("sess-1", dux_core::model::DesiredRunning::Running)
            .expect("desired running");
        store
            .set_last_focused_tab("sess-1", Some("tab-x"))
            .expect("focused tab");
        // A STANDALONE agent created after the upgrade, so the reopen below has
        // one to bring back. Only the `initial_branch` heal runs again on that
        // second open (the title freeze is one-time, gated on the migration that
        // first added the column), and for a folder row that heal would be a
        // no-op with or without its kind gate, because the row's branch columns
        // are empty by design. What the reopen pins is the OUTCOME: the row
        // survives a close and reopen as a folder, with no branch identity
        // invented for it and its title exactly as written.
        store
            .upsert_session(&AgentSession {
                id: "sess-folder".to_string(),
                slot_tab_id: "sess-folder-slot".to_string(),
                provider: ProviderKind::from_str("claude"),
                title: Some("My Notes".to_string()),
                started_providers: Vec::new(),
                desired_running: false,
                auto_reopen_enabled: true,
                status: SessionStatus::Detached,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                last_focused_tab: None,
                workspace: AgentWorkspace::Folder(FolderWorkspace::chosen(
                    "/home/someone/My Notes".to_string(),
                )),
            })
            .expect("create a standalone agent");
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        sessions
    };

    // Second run: everything old is still there, and the new writes stuck.
    let store = SessionStore::open(&path).expect("reopen");
    let mut sessions = store.load_sessions().expect("reload");
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(sessions.len(), 4);

    // The standalone row came back a folder, with no branch identity invented
    // for it by either backfill and its title left exactly as written.
    let folder = session(&sessions, "sess-folder");
    assert_eq!(folder.folder_path(), Some("/home/someone/My Notes"));
    assert_eq!(folder.branch_name(), None);
    assert_eq!(folder.initial_branch(), None);
    assert_eq!(folder.project_id(), None);
    assert_eq!(folder.title.as_deref(), Some("My Notes"));

    // The untouched rows are byte-for-byte what the first open produced: the
    // second `migrate()` must not re-backfill anything.
    for (before, after) in migrated.iter().zip(sessions.iter()) {
        if before.id == "sess-2" || before.id == "sess-1" {
            continue; // deliberately written above
        }
        assert_reopened_unchanged(before, after);
    }

    assert_eq!(session(&sessions, "sess-2").status, SessionStatus::Active);
    assert!(session(&sessions, "sess-1").desired_running);
    assert_eq!(
        session(&sessions, "sess-1").last_focused_tab.as_deref(),
        Some("tab-x")
    );
    assert_eq!(
        store.last_seen_version().expect("read"),
        Some("v0.7.0".to_string())
    );
    // The original rows kept their identity through both opens.
    assert_eq!(
        session(&sessions, "sess-3")
            .branch_name()
            .expect("an upgraded row is a managed agent"),
        "dux/quiet-moose"
    );
    assert_eq!(store.load_projects().expect("projects").len(), 2);
}

#[test]
fn a_migrated_title_is_not_re_frozen_when_a_later_agent_leaves_it_null() {
    // `title IS NULL` is the ongoing state of an auto-named agent, so the
    // one-time title freeze must never run again. If it did, every agent created
    // after the upgrade would have its name pinned on the next config reload and
    // would stop tracking its branch.
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("first open");
    let now = Utc::now();
    store
        .upsert_session(&AgentSession {
            id: "sess-new".to_string(),
            slot_tab_id: "sess-new-slot".to_string(),
            provider: ProviderKind::new("claude"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
            workspace: dux_core::model::AgentWorkspace::Managed(
                dux_core::model::ManagedWorkspace {
                    project_id: "proj-widget".to_string(),
                    project_path: None,
                    source_branch: "main".to_string(),
                    branch_name: "dux/post-upgrade".to_string(),
                    initial_branch: "dux/post-upgrade".to_string(),
                    branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                    worktree_path: "/tmp/post-upgrade".to_string(),
                },
            ),
        })
        .expect("insert a post-upgrade agent");
    drop(store);

    let store = SessionStore::open(&path).expect("second open");
    let sessions = store.load_sessions().expect("load");
    assert_eq!(
        session(&sessions, "sess-new").title,
        None,
        "the one-time title freeze re-ran and pinned an auto-named agent"
    );
    // ...while the legacy agents keep the title they came out of the freeze with:
    // the one the user had set, and the branch name for the auto-named one.
    assert_eq!(
        session(&sessions, "sess-1").title.as_deref(),
        Some("Lively otter")
    );
    assert_eq!(
        session(&sessions, "sess-2").title.as_deref(),
        Some("dux/brave-ferret")
    );
}

#[test]
fn every_column_added_since_is_nullable_or_defaulted_so_an_older_binary_can_still_insert() {
    // The downgrade property that IS testable in one checkout. An older binary's
    // INSERT names only the columns it knows about, so every column added after
    // it must be satisfiable without being named. A `not null` column with no
    // default would make that INSERT fail, which is how an upgrade becomes a
    // one-way door.
    let (_tmp, path) = old_database();
    let store = SessionStore::open(&path).expect("open");
    drop(store);

    // The columns the old binary named in its own INSERTs.
    // Only the columns OUTSIDE this set are the ones the property is about: an
    // original `not null` column with no default is fine, because the old binary
    // always supplied it.
    let original: &[(&str, &[&str])] = &[
        (
            "agent_sessions",
            &[
                "id",
                "project_id",
                "provider",
                "source_branch",
                "branch_name",
                "worktree_path",
                "status",
                "created_at",
                "updated_at",
            ],
        ),
        ("projects", &["id", "path", "created_at", "updated_at"]),
    ];

    let conn = Connection::open(&path).expect("reopen raw");
    for (table, original_columns) in original {
        let mut stmt = conn
            .prepare(&format!("pragma table_info({table})"))
            .expect("table_info");
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,         // name
                    row.get::<_, i64>(3)? != 0,       // notnull
                    row.get::<_, Option<String>>(4)?, // dflt_value
                ))
            })
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        let mut added = 0usize;
        for (name, not_null, default) in rows {
            if original_columns.contains(&name.as_str()) {
                continue;
            }
            added += 1;
            assert!(
                !not_null || default.is_some(),
                "{table}.{name} was added after {table} shipped and is NOT NULL with \
                 no default, so an older binary's INSERT that does not name it would fail"
            );
        }
        assert!(
            added > 0,
            "{table} gained no columns, so this test is checking nothing"
        );
    }

    // And prove it, rather than only asserting the schema shape: replay the exact
    // INSERT the old binary issued against the migrated table.
    conn.execute_batch(
        "insert into agent_sessions
           (id, project_id, provider, source_branch, branch_name, worktree_path, status, created_at, updated_at)
         values ('sess-legacy-insert', 'proj-widget', 'claude', 'main', 'dux/old-writer',
                 '/tmp/old-writer', 'active', '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z');
         insert into projects (id, path, created_at, updated_at)
         values ('proj-legacy-insert', '/home/ada/code/legacy',
                 '2024-02-01T00:00:00Z', '2024-02-01T00:00:00Z');",
    )
    .expect("an older binary's INSERT must still satisfy the migrated schema");
    drop(conn);

    // ...and the current binary reads what the old writer wrote.
    let store = SessionStore::open(&path).expect("reopen through the store");
    let sessions = store.load_sessions().expect("load");
    assert_eq!(
        session(&sessions, "sess-legacy-insert")
            .branch_name()
            .expect("an upgraded row is a managed agent"),
        "dux/old-writer"
    );
    // The ungated `initial_branch` self-heal covers the row the old writer left
    // empty, so nothing is stranded without a lineage.
    assert_eq!(
        session(&sessions, "sess-legacy-insert")
            .initial_branch()
            .expect("an upgraded row is a managed agent"),
        "dux/old-writer"
    );
}

#[test]
fn opening_a_database_this_build_created_is_a_no_op_the_second_time() {
    // The baseline the old-database tests are compared against: a fresh database
    // must also be stable across opens, or "nothing changed" would prove nothing.
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("sessions.sqlite3");
    let now = Utc::now();
    {
        let store = SessionStore::open(&path).expect("create");
        store
            .upsert_project(&dux_core::config::ProjectConfig {
                id: "p1".to_string(),
                path: "/home/ada/code/fresh".to_string(),
                name: Some("fresh".to_string()),
                default_provider: Some("codex".to_string()),
                leading_branch: None,
                auto_reopen_agents: Some(true),
                startup_command: Some("just setup".to_string()),
                env: std::collections::BTreeMap::from([("TOKEN".to_string(), "abc".to_string())]),
            })
            .expect("upsert project");
        store
            .create_session(&AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: ProviderKind::new("codex"),
                title: Some("fresh".to_string()),
                started_providers: vec!["codex".to_string()],
                desired_running: true,
                auto_reopen_enabled: false,
                status: SessionStatus::Active,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: dux_core::model::AgentWorkspace::Managed(
                    dux_core::model::ManagedWorkspace {
                        project_id: "p1".to_string(),
                        project_path: Some("/home/ada/code/fresh".to_string()),
                        source_branch: "main".to_string(),
                        branch_name: "dux/fresh".to_string(),
                        initial_branch: "dux/fresh".to_string(),
                        branch_provenance: dux_core::model::BranchProvenance::CreatedByDux,
                        worktree_path: "/tmp/fresh".to_string(),
                    },
                ),
            })
            .expect("create session");
    }

    let store = SessionStore::open(&path).expect("reopen");
    let sessions = store.load_sessions().expect("load");
    assert_eq!(sessions.len(), 1);
    // The agent's identity is the part a second open must not silently repair:
    // its pointer still names the tab created with it, and that tab is still
    // the only one. A session built by hand with a pointer at no row would be
    // healed on the reopen, and this baseline would be measuring the heal.
    assert_eq!(sessions[0].slot_tab_id, "s1-slot");
    let tabs = store.load_agent_tabs().expect("tabs");
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].id, "s1-slot");
    assert_eq!(tabs[0].session_id, "s1");
    assert_eq!(sessions[0].title.as_deref(), Some("fresh"));
    assert!(sessions[0].desired_running);
    assert!(!sessions[0].auto_reopen_enabled);
    assert_eq!(sessions[0].started_providers, vec!["codex".to_string()]);
    assert_eq!(sessions[0].provider.as_str(), "codex");

    let projects = store.load_projects().expect("projects");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].startup_command.as_deref(), Some("just setup"));
    assert_eq!(
        projects[0].env.get("TOKEN").map(String::as_str),
        Some("abc")
    );
}

/// The first time a provider's conversations are kept, every agent that ran it
/// gets a record for its first tab that continues its earlier conversation once;
/// an agent that never ran it, and every extra tab, gets none, and a second open
/// adds nothing.
#[test]
fn earlier_conversations_get_one_continue_once_record_per_provider_and_only_once() {
    let (_tmp, path) = old_database();
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute(
            "update agent_sessions set started_providers = '[\"claude\",\"codex\"]' \
             where id = 'sess-1'",
            [],
        )
        .expect("an agent that used two providers");
    }
    let store = SessionStore::open(&path).expect("open");
    store
        .insert_agent_tab(&AgentTab {
            id: "extra".to_string(),
            session_id: "sess-1".to_string(),
            provider: ProviderKind::new("claude"),
            sort_order: 1,
            created_at: Utc::now(),
        })
        .expect("an extra tab");
    assert_eq!(
        store
            .seed_continue_once_rows("claude", "claude")
            .expect("seed"),
        1
    );
    assert_eq!(
        store
            .seed_continue_once_rows("codex", "codex")
            .expect("seed"),
        1
    );
    assert_eq!(
        store
            .seed_continue_once_rows("opencode", "opencode")
            .expect("seed"),
        0
    );
    let first = session(&store.load_sessions().expect("sessions"), "sess-1")
        .slot_tab_id
        .clone();
    let rows = store.tab_conversations().expect("rows");
    assert_eq!(rows.len(), 2, "one per provider the agent used: {rows:?}");
    for row in &rows {
        assert_eq!(row.tab_id, first, "only the first tab");
        assert!(row.continue_once && row.conversation_id.is_none() && !row.used);
    }
    drop(store);

    let store = SessionStore::open(&path).expect("reopen");
    assert_eq!(
        store
            .seed_continue_once_rows("claude", "claude")
            .expect("again"),
        0
    );
    assert_eq!(store.tab_conversations().expect("rows").len(), 2);
}

/// An agent a released dux left running gets its first tab marked running,
/// once: its stopped neighbours stay unmarked, and a later stop of that tab is
/// not undone by the next open.
#[test]
fn a_running_agents_first_tab_is_marked_running_once() {
    let (_tmp, path) = old_database();
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(
            "alter table agent_sessions add column desired_running integer not null default 0;
             update agent_sessions set desired_running = 1 where id = 'sess-1';",
        )
        .expect("a running agent, as 0.6.0 recorded it");
    }
    let store = SessionStore::open(&path).expect("open");
    let first = session(&store.load_sessions().expect("sessions"), "sess-1")
        .slot_tab_id
        .clone();
    let running: Vec<String> = store
        .load_tabs_wanted_running()
        .expect("intent")
        .into_iter()
        .map(dux_core::ids::TabId::into_string)
        .collect();
    assert_eq!(running, vec![first.clone()]);

    store
        .set_tab_desired_running(&first, dux_core::model::DesiredRunning::Stopped)
        .expect("stopped on purpose");
    drop(store);
    let store = SessionStore::open(&path).expect("reopen");
    assert!(
        store.load_tabs_wanted_running().expect("intent").is_empty(),
        "a second open copies nothing"
    );
}

/// Every row of `table`, each column as text, in rowid order: what a second
/// open must leave exactly as it was.
fn dump(conn: &Connection, table: &str, columns: &str) -> Vec<Vec<Option<String>>> {
    let mut stmt = conn
        .prepare(&format!("select {columns} from {table} order by rowid"))
        .expect("prepare");
    let width = stmt.column_count();
    stmt.query_map([], |row| {
        (0..width)
            .map(|at| {
                row.get::<_, rusqlite::types::Value>(at)
                    .map(|value| match value {
                        rusqlite::types::Value::Null => None,
                        rusqlite::types::Value::Integer(n) => Some(n.to_string()),
                        rusqlite::types::Value::Text(text) => Some(text),
                        other => Some(format!("{other:?}")),
                    })
            })
            .collect()
    })
    .expect("query")
    .collect::<Result<Vec<_>, _>>()
    .expect("rows")
}

const AGENT_RECORD_COLUMNS: &str = "agent_id, recorded_how, names, project_id, project_name, \
    project_path, provider_first, workspace_kind, (select path from worktree_records w \
    where w.id = worktree_id), directory, folder_origin, folder_fate, created_at, \
    deleted_at, deleted_how";

const WORKTREE_RECORD_COLUMNS: &str = "origin, recorded_how, project_id, project_name, \
    project_path, path, branch_first, branch_last, branch_origin, made_at, state, \
    state_reason, folder_left_behind, dev, ino, birth_ns";

/// A database the dux before records wrote: today's schema without the record
/// tables, holding one of each thing the first open can rebuild a record from.
fn database_before_records() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("sessions.sqlite3");
    drop(SessionStore::open(&path).expect("create"));
    let conn = Connection::open(&path).expect("open raw");
    conn.execute_batch(
        r"
        drop view worktree_records_now;
        drop table agent_records;
        drop table worktree_records;
        insert into projects (id, path, name, created_at, updated_at)
        values ('p1', '/home/ada/code/widget', 'widget', 'x', 'x');
        insert into agent_sessions
          (id, project_id, provider, source_branch, branch_name, initial_branch,
           branch_provenance, worktree_path, title, project_path, status, created_at,
           updated_at, workspace_kind, folder_path, folder_origin)
        values
          ('made', 'p1', 'claude', 'main', 'dux/otter-2', 'dux/otter', 'created',
           '/w/otter', 'Otter', '/home/ada/code/widget', 'active',
           '2024-01-01T00:00:00Z', '2024-01-02T00:00:00Z', 'managed', null, 'chosen'),
          ('adopted', 'p1', 'codex', 'main', 'old-work', 'old-work', 'adopted',
           '/w/old-work', null, '/home/ada/code/widget', 'active',
           '2024-01-03T00:00:00Z', '2024-01-03T00:00:00Z', 'managed', null, 'chosen'),
          ('theirs', 'p1', 'claude', 'main', 'mine', 'mine', 'attached',
           '', 'Theirs', '/home/ada/code/widget', 'active',
           '2024-01-04T00:00:00Z', '2024-01-04T00:00:00Z', 'external', '/home/ada/mine',
           'chosen'),
          ('notes', '', 'claude', '', '', '', 'created', '', null, null, 'active',
           '2024-01-05T00:00:00Z', '2024-01-05T00:00:00Z', 'folder', '/home/ada/notes',
           'chosen');
        insert into pending_worktree_removals
          (session_id, label, project_id, project_path, worktree_path, source_branch,
           branch_name, initial_branch, branch_provenance, created_at)
        values ('removing', 'Ferret', 'p1', '/home/ada/code/widget', '/w/ferret', 'main',
                'dux/ferret-2', 'dux/ferret', 'created', '2024-02-01T00:00:00Z');
        insert into pending_folder_removals
          (session_id, label, folder_path, folder_device, folder_inode, created_at)
        values ('scratch', 'scratch', '/home/ada/.config/dux/agents/scratch', 1, 2,
                '2024-02-02T00:00:00Z');
        insert into leftover_worktree_folders
          (path, project_id, branches, branch_provenance, dev, ino, birth_ns, created_at)
        values ('/w/left', 'p1', '', 'created', 3, 4, 5, '2024-02-03T00:00:00Z'),
               ('/w/managers', 'p1', '', null, 6, 7, null, '2024-02-04T00:00:00Z');
        ",
    )
    .expect("the database before records");
    drop(conn);
    (tmp, path)
}

/// The first open by a dux that keeps records rebuilds one from each thing the
/// database holds, marked as rebuilt, and a second open adds and changes none.
#[test]
fn the_first_open_with_records_rebuilds_them_from_what_is_stored_and_the_second_adds_none() {
    let (_tmp, path) = database_before_records();

    drop(SessionStore::open(&path).expect("first open"));

    let conn = Connection::open(&path).expect("read");
    let text = |value: &str| Some(value.to_string());
    let agents = dump(&conn, "agent_records", AGENT_RECORD_COLUMNS);
    assert_eq!(
        agents,
        vec![
            vec![
                text("removing"),
                text("update_from_pending_removal"),
                text("[\"Ferret\"]"),
                text("p1"),
                text("widget"),
                text("/home/ada/code/widget"),
                None,
                text("managed"),
                text("/w/ferret"),
                text("/w/ferret"),
                None,
                None,
                None,
                text("2024-02-01T00:00:00Z"),
                text("agent_delete"),
            ],
            vec![
                text("scratch"),
                text("update_from_pending_folder_removal"),
                text("[\"scratch\"]"),
                None,
                None,
                None,
                None,
                text("folder"),
                None,
                text("/home/ada/.config/dux/agents/scratch"),
                text("created"),
                text("removing"),
                None,
                text("2024-02-02T00:00:00Z"),
                text("agent_delete"),
            ],
            vec![
                text("made"),
                text("update_from_agent"),
                text("[\"Otter\"]"),
                text("p1"),
                text("widget"),
                text("/home/ada/code/widget"),
                None,
                text("managed"),
                text("/w/otter"),
                text("/w/otter"),
                None,
                None,
                text("2024-01-01T00:00:00Z"),
                None,
                None,
            ],
            vec![
                text("adopted"),
                text("update_from_agent"),
                text("[\"old-work\"]"),
                text("p1"),
                text("widget"),
                text("/home/ada/code/widget"),
                None,
                text("managed"),
                text("/w/old-work"),
                text("/w/old-work"),
                None,
                None,
                text("2024-01-03T00:00:00Z"),
                None,
                None,
            ],
            vec![
                text("theirs"),
                text("update_from_agent"),
                text("[\"Theirs\"]"),
                text("p1"),
                text("widget"),
                text("/home/ada/code/widget"),
                None,
                text("external"),
                text("/home/ada/mine"),
                text("/home/ada/mine"),
                None,
                None,
                text("2024-01-04T00:00:00Z"),
                None,
                None,
            ],
            vec![
                text("notes"),
                text("update_from_agent"),
                text("[\"notes\"]"),
                None,
                None,
                None,
                None,
                text("folder"),
                None,
                text("/home/ada/notes"),
                text("chosen"),
                None,
                text("2024-01-05T00:00:00Z"),
                None,
                None,
            ],
        ]
    );
    let worktrees = dump(&conn, "worktree_records", WORKTREE_RECORD_COLUMNS);
    let project = [text("p1"), text("widget"), text("/home/ada/code/widget")];
    let row = |head: [Option<String>; 2], tail: Vec<Option<String>>| {
        head.into_iter()
            .chain(project.clone())
            .chain(tail)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        worktrees,
        vec![
            row(
                [text("created"), text("update_from_pending_removal")],
                vec![
                    text("/w/ferret"),
                    text("dux/ferret"),
                    text("dux/ferret-2"),
                    text("created"),
                    None,
                    text("removing"),
                    text("agent_delete"),
                    text("0"),
                    None,
                    None,
                    None,
                ],
            ),
            row(
                [text("created"), text("update_from_leftover")],
                vec![
                    text("/w/left"),
                    None,
                    None,
                    None,
                    None,
                    text("removed"),
                    None,
                    text("1"),
                    text("3"),
                    text("4"),
                    text("5"),
                ],
            ),
            row(
                [text("unknown"), text("update_from_leftover")],
                vec![
                    text("/w/managers"),
                    None,
                    None,
                    None,
                    None,
                    text("removed"),
                    None,
                    text("1"),
                    text("6"),
                    text("7"),
                    None,
                ],
            ),
            row(
                [text("created"), text("update_from_agent")],
                vec![
                    text("/w/otter"),
                    text("dux/otter"),
                    text("dux/otter-2"),
                    text("created"),
                    None,
                    text("present"),
                    None,
                    text("0"),
                    None,
                    None,
                    None,
                ],
            ),
            row(
                [text("created"), text("update_from_adopting_agent")],
                vec![
                    text("/w/old-work"),
                    text("old-work"),
                    text("old-work"),
                    text("adopted"),
                    None,
                    text("present"),
                    None,
                    text("0"),
                    None,
                    None,
                    None,
                ],
            ),
            row(
                [text("imported"), text("update_from_agent")],
                vec![
                    text("/home/ada/mine"),
                    text("mine"),
                    text("mine"),
                    None,
                    None,
                    text("present"),
                    None,
                    text("0"),
                    None,
                    None,
                    None,
                ],
            ),
        ]
    );
    let everything = |conn: &Connection| {
        (
            dump(conn, "agent_records", "*"),
            dump(conn, "worktree_records", "*"),
        )
    };
    let before = everything(&conn);
    drop(conn);

    drop(SessionStore::open(&path).expect("second open"));

    let conn = Connection::open(&path).expect("read again");
    assert_eq!(everything(&conn), before);
}

/// An older dux run on the file deletes an agent's row without closing its
/// record, and adds one with no record: the next open closes the first as not
/// recorded, keeping what is left of it, and records the second as found.
#[test]
fn what_an_older_dux_did_to_the_agents_is_mended_at_the_next_open() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let path = tmp.path().join("sessions.sqlite3");
    {
        let store = SessionStore::open(&path).expect("create");
        let now = Utc::now();
        store
            .create_session(&AgentSession {
                id: "s1".to_string(),
                slot_tab_id: "s1-slot".to_string(),
                provider: ProviderKind::new("claude"),
                title: Some("Otter".to_string()),
                started_providers: vec!["claude".to_string()],
                desired_running: false,
                auto_reopen_enabled: true,
                status: SessionStatus::Active,
                created_at: now,
                updated_at: now,
                last_focused_tab: None,
                workspace: AgentWorkspace::Folder(FolderWorkspace::chosen(
                    "/home/ada/notes".to_string(),
                )),
            })
            .expect("create");
    }
    let conn = Connection::open(&path).expect("an older dux");
    conn.execute_batch(
        "delete from agent_sessions where id = 's1';
         insert into agent_sessions
           (id, project_id, provider, source_branch, branch_name, worktree_path, status,
            created_at, updated_at)
         values ('s2', 'p1', 'claude', 'main', 'dux/new', '/w/new', 'active',
                 '2024-03-01T00:00:00Z', '2024-03-01T00:00:00Z');",
    )
    .expect("what an older dux writes");
    drop(conn);

    drop(SessionStore::open(&path).expect("reopen"));

    let conn = Connection::open(&path).expect("read");
    let agents = dump(
        &conn,
        "agent_records",
        "agent_id, recorded_how, deleted_at is not null, deleted_how, tabs ->> '$[0].id', \
         (select recorded_how from worktree_records w where w.id = worktree_id)",
    );
    let text = |value: &str| Some(value.to_string());
    assert_eq!(
        agents,
        vec![
            vec![
                text("s1"),
                text("at_create"),
                text("1"),
                text("not_recorded"),
                text("s1-slot"),
                None,
            ],
            vec![
                text("s2"),
                text("found_at_start"),
                text("0"),
                None,
                None,
                text("found_at_start"),
            ],
        ]
    );
}
