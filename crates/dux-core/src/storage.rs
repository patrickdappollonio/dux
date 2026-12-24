//! The SQLite session database (sessions.sqlite3): projects, agent sessions,
//! tabs and pull-request associations, with its migrations.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::config::ProjectConfig;
use crate::model::{AgentSession, AgentTab, ProviderKind, SessionStatus};
use crate::text::count_of;

mod records;

pub use records::{
    AgentWorktree, ClaimLook, CreatedFolderFate, DuxMadeWorktree, GitListing, HeldRecord,
    HeldVerdicts, NewWorktreeRecord, RecordProject, RecordRecreate, RecordToRemove, Registration,
    RemovalMark, UnsettledWorktree, WorktreeBranchOrigin, WorktreeLook, WorktreeOrigin,
    WorktreeRecordId, WorktreeRecordedHow, WorktreeState, WorktreeStateReason,
};

/// A stored PR association loaded from the database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredPr {
    /// The agent session the pull request is associated with.
    pub session_id: String,
    /// The pull request's number.
    pub pr_number: u64,
    /// The GitHub host it lives on.
    pub host: String,
    /// The repository, as `owner/name`.
    pub owner_repo: String,
    /// The pull request's state as last seen.
    pub state: String,
    /// The pull request's title.
    pub title: String,
    /// The pull request's web address.
    pub url: String,
}

/// How [`SessionStore::seed_pr_for_tests`] associates a pull request.
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, Debug)]
pub enum SeededPr {
    /// Found by the sync on one of the agent's branches.
    Found,
    /// Attached by the user.
    Attached,
}

/// The `app_state` key holding the last dux version whose first-load screen was
/// shown. One key, one meaning; see [`SessionStore::last_seen_version`].
const LAST_SEEN_VERSION_KEY: &str = "last_seen_version";

/// The `app_state` key holding this dux's instance id; see
/// [`SessionStore::instance_id`].
const INSTANCE_ID_KEY: &str = "instance_id";

/// The `app_state` key present until a start has read where the branches the
/// branch list upgrade recorded point.
const BRANCH_TIPS_UNREAD_KEY: &str = "branch_tips_unread";

/// A branch the branch list upgrade recorded, and where git can be asked for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UntippedBranch {
    pub(crate) session_id: String,
    pub(crate) name: String,
    pub(crate) worktree: String,
    pub(crate) project: String,
}

impl UntippedBranch {
    /// The commit the branch points at, asked of its worktree, then of its
    /// project. Blocks for as long as their drives take.
    pub(crate) fn read_tip(&self) -> Option<String> {
        [&self.worktree, &self.project]
            .into_iter()
            .map(std::path::Path::new)
            .filter(|dir| {
                !dir.as_os_str().is_empty()
                    && matches!(
                        crate::folder_wait::look(dir).wait(),
                        crate::folder_wait::Late::Answered(place) if !place.is_gone()
                    )
            })
            .find_map(|dir| {
                crate::git::resolve_branch_oid(dir, &self.name)
                    .ok()
                    .flatten()
            })
    }
}

/// The `app_state` key recording that the one-time tab position migration ran.
const TAB_POSITIONS_KEY: &str = "tab_positions_renumbered";

/// The `app_state` key recording that each agent's `desired_running` was copied
/// to its first tab.
const TAB_RUN_INTENT_KEY: &str = "tab_desired_running_copied";

/// The failure of [`SessionStore::set_tab_positions`] when an id in the order
/// is not a tab of the agent: dux's records disagree about which tabs it has.
#[derive(Debug)]
pub(crate) struct TabNotOfAgent {
    /// The id that is not one of the agent's tabs.
    pub tab_id: String,
    /// The agent whose tabs were being reordered.
    pub session_id: String,
}

impl std::fmt::Display for TabNotOfAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "tab {} is not a tab of agent {}, so it cannot be placed",
            self.tab_id, self.session_id
        )
    }
}

impl std::error::Error for TabNotOfAgent {}

/// See [`SessionStore::tab_conversation_stamp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConversationStamp {
    /// How many `tab_conversations` rows this store has inserted, updated or deleted.
    own: u64,
    /// SQLite's `data_version`: it differs after another connection commits.
    others: i64,
}

/// The open session database: the one connection dux reads and writes `sessions.sqlite3` through.
#[derive(Debug)]
pub struct SessionStore {
    conn: Connection,
    /// dux's worktrees folder, where the records place each worktree inside it.
    worktrees_root: records::RootBeside,
    /// How many rows of `tab_conversations` this connection has changed.
    tab_conversation_changes: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Test builds only: this connection among the session databases open in test
    /// folders. Declared after `conn`, so the connection has closed when it drops.
    #[cfg(any(test, feature = "test-support"))]
    open_in_test: Option<crate::test_scratch::OpenSessionDb>,
}

#[cfg(any(test, feature = "test-support"))]
impl SessionStore {
    /// Test builds only: refuses every read and write of this connection from now on and counts
    /// each one tried, so a test shows a question is answered without the database.
    ///
    /// # Panics
    ///
    /// Panics when the refusal cannot be set.
    #[must_use]
    pub fn refuse_every_read_for_tests(&self) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        let tried = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&tried);
        // A cached statement was authorized when it was first prepared.
        self.conn.flush_prepared_statement_cache();
        self.conn
            .authorizer(Some(move |_: rusqlite::hooks::AuthContext<'_>| {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                rusqlite::hooks::Authorization::Deny
            }))
            .expect("set the authorizer");
        tried
    }

    /// Test builds only: counts each statement this connection prepares from now on that
    /// reads which record of an agent is its newest, as reading an agent's worktree record
    /// does, and lets every one through.
    ///
    /// # Panics
    ///
    /// Panics when the count cannot be set.
    #[must_use]
    pub fn count_agent_record_reads_for_tests(
        &self,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        let read = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&read);
        // A cached statement was authorized when it was first prepared.
        self.conn.flush_prepared_statement_cache();
        self.conn
            .authorizer(Some(move |context: rusqlite::hooks::AuthContext<'_>| {
                if let rusqlite::hooks::AuthAction::Read {
                    table_name: "agent_records",
                    column_name: "seq",
                } = context.action
                {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                rusqlite::hooks::Authorization::Allow
            }))
            .expect("set the authorizer");
        read
    }
}

/// SQLite appends its journal suffix to the whole file name (`sessions.sqlite3-wal`),
/// so this appends to the OS string rather than treating it as an extension.
fn sidecar_path(db: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// A write transaction that takes the write lock when it begins: a deferred one
/// starts as a read and is refused outright when another connection commits in between.
fn immediate_tx(conn: &Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)
}

fn encode_identities(identities: &[crate::process_sessions::ProcessIdentity]) -> String {
    identities
        .iter()
        .map(|identity| format!("{}:{}:{}", identity.pid, identity.start_time, identity.boot))
        .collect::<Vec<_>>()
        .join(",")
}

fn decode_identities(text: &str) -> Vec<crate::process_sessions::ProcessIdentity> {
    text.split(',')
        .filter_map(|entry| {
            let mut fields = entry.split(':');
            let pid = fields.next()?.parse().ok()?;
            let start_time = fields.next()?.parse().ok()?;
            // No boot recorded: void, as an identity from another boot is.
            let boot = fields
                .next()
                .and_then(|boot| boot.parse().ok())
                .unwrap_or(0);
            Some(crate::process_sessions::ProcessIdentity {
                pid,
                start_time,
                boot,
            })
        })
        .collect()
}

/// Kept branches as stored: one line per branch, its commit or `-`, its
/// provenance or `-`, and its name; a refname, commit id and provenance hold no spaces.
fn encode_kept_branches(branches: &[crate::git::KeptBranch]) -> String {
    branches
        .iter()
        .map(|kept| {
            format!(
                "{} {} {}",
                kept.oid.as_deref().unwrap_or("-"),
                kept.provenance
                    .map_or("-", |provenance| provenance.as_str()),
                kept.name
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// [`encode_kept_branches`] read back. A line written before branches carried
/// their own provenance (`<commit> <name>`) takes the record's.
fn decode_kept_branches(
    stored: &str,
    record_provenance: Option<crate::model::BranchProvenance>,
) -> Vec<crate::git::KeptBranch> {
    stored
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (oid, second, third) = (fields.next()?, fields.next()?, fields.next());
            let (provenance, name) = match third {
                Some(name) => (
                    (second != "-").then(|| crate::model::BranchProvenance::from_str(second)),
                    name,
                ),
                None => (record_provenance, second),
            };
            Some(crate::git::KeptBranch {
                name: name.to_string(),
                oid: (oid != "-").then(|| oid.to_string()),
                provenance,
            })
        })
        .collect()
}

/// A folder dux created for a standalone agent, to delete once its processes are
/// gone: written when the agent's record is deleted, cleared when removal ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingFolderRemoval {
    /// The deleted agent.
    pub session_id: String,
    /// The agent's name at the time, for the status that reports it.
    pub label: String,
    /// The folder.
    pub path: String,
    /// The identity it had when dux created it.
    pub identity: crate::model::DirectoryIdentity,
}

/// A worktree removal the user asked for that dux has not finished, kept so a
/// quit or crash mid-removal does not leave a worktree and branch no agent owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingWorktreeRemoval {
    pub session_id: String,
    /// The agent's name at the time, for the status that reports it.
    pub label: String,
    pub project_path: String,
    pub managed: crate::model::ManagedWorkspace,
    /// What the removal does with the agent's branches, decided when the
    /// delete was admitted.
    pub branches: crate::branch_history::BranchPlan,
    /// The sessions the agent's processes ran in, so a later start can end
    /// whatever of them outlived dux.
    pub process_sessions: Vec<crate::process_sessions::ProcessSession>,
    /// Every session registered in the folder with its owner's kind and what was
    /// recorded running in each; rebuilt into a registry at the next start.
    pub process_registry: crate::process_sessions::RegistrySnapshot,
    /// What was running in them when the delete began, by identity: a later
    /// start acts on a leaderless session only through these.
    pub(crate) process_snapshot: Vec<crate::process_sessions::ProcessIdentity>,
}

/// Whether `agent_sessions.initial_branch` appeared in this open, which is when
/// the one-time title freeze runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InitialBranchColumn {
    /// The column was just added.
    JustAdded,
    /// The column was already there.
    AlreadyThere,
}

impl SessionStore {
    /// Opens the database at `path`, tightens its files to owner-only, and brings its schema up to
    /// date.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be opened, the connection cannot be configured, or a migration
    /// fails.
    #[track_caller]
    pub fn open(path: &std::path::Path) -> Result<Self> {
        #[cfg(any(test, feature = "test-support"))]
        let admitted = crate::test_scratch::admit_session_db(path, std::panic::Location::caller())
            .map_err(anyhow::Error::msg)?;
        let conn =
            Connection::open(path).with_context(|| format!("failed to open {}", path.display()))?;
        // WAL lets the engine's connection and the workers' own connections share the
        // file; the busy timeout makes a writer/writer overlap a wait, not SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        // `journal_mode` returns a row, so use execute_batch, which ignores it
        // (`:memory:` stays in "memory" mode, a harmless no-op).
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        // Mirrors config.toml's 0600. SQLite creates the file and its sidecars at the
        // umask with no API to set their mode, so tighten them on every open; the
        // owner-only config directory is what closes the sidecar gap for good.
        for path in [
            path.to_path_buf(),
            sidecar_path(path, "-wal"),
            sidecar_path(path, "-shm"),
        ] {
            crate::file_modes::restrict_to_owner_best_effort(&path, "session database");
        }
        let mut store = Self::with_connection(conn);
        #[cfg(any(test, feature = "test-support"))]
        {
            store.open_in_test = Some(admitted);
        }
        store.worktrees_root = records::RootBeside::of(path);
        store.migrate()?;
        Ok(store)
    }

    /// Opens a second connection for anything that reads or writes an already-open
    /// database after start-up; unlike [`Self::open`], it runs no migrations or repairs.
    ///
    /// # Errors
    ///
    /// Fails when the database cannot be opened.
    #[track_caller]
    pub fn open_live(path: &std::path::Path) -> Result<Self> {
        #[cfg(any(test, feature = "test-support"))]
        let admitted = crate::test_scratch::admit_session_db(path, std::panic::Location::caller())
            .map_err(anyhow::Error::msg)?;
        let conn =
            Connection::open(path).with_context(|| format!("failed to open {}", path.display()))?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let mut store = Self::with_connection(conn);
        #[cfg(any(test, feature = "test-support"))]
        {
            store.open_in_test = Some(admitted);
        }
        store.worktrees_root = records::RootBeside::of(path);
        Ok(store)
    }

    /// Writes every change in the write-ahead log into the database file and empties the log,
    /// answering whether all of them got there; a reader in the middle of a transaction can
    /// hold some back.
    ///
    /// # Errors
    ///
    /// Fails when SQLite cannot run the checkpoint.
    pub fn checkpoint_write_ahead_log(&self) -> Result<bool> {
        let busy: i64 = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .context("failed to write the session database's write-ahead log into it")?;
        Ok(busy == 0)
    }

    /// The store over `conn`, counting the changes it makes to `tab_conversations`.
    fn with_connection(conn: Connection) -> Self {
        let tab_conversation_changes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counter = std::sync::Arc::clone(&tab_conversation_changes);
        // The hook is refused only on a connection dux does not own, and dux
        // opened this one.
        let _ = conn.update_hook(Some(
            move |_: rusqlite::hooks::Action, _: &str, table: &str, _: i64| {
                if table == "tab_conversations" {
                    counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            },
        ));
        Self {
            conn,
            worktrees_root: records::RootBeside::default(),
            tab_conversation_changes,
            #[cfg(any(test, feature = "test-support"))]
            open_in_test: None,
        }
    }

    /// How many `tab_conversations` rows this store has inserted, updated or deleted; a
    /// record read at this number is still the stored one while it holds, as far as
    /// dux's own connection is concerned.
    pub(crate) fn tab_conversation_changes(&self) -> u64 {
        self.tab_conversation_changes
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// What a read of all of `tab_conversations` is valid at: it is the stored one
    /// while the stamp holds. It moves when this store changes a row, and when
    /// another connection to the database commits anything, so the rows are read
    /// again whoever wrote them.
    pub(crate) fn tab_conversation_stamp(&self) -> ConversationStamp {
        let others = self
            .conn
            .pragma_query_value(None, "data_version", |row| row.get::<_, i64>(0))
            .unwrap_or_else(|_| {
                // Not knowing whether another connection wrote counts as a change.
                self.tab_conversation_changes
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                0
            });
        ConversationStamp {
            own: self.tab_conversation_changes(),
            others,
        }
    }

    fn migrate(&self) -> Result<()> {
        self.migrate_projects_and_sessions_tables()?;
        self.migrate_session_identity_columns()?;
        self.migrate_session_state_columns()?;
        self.migrate_pull_request_tables()?;
        self.migrate_housekeeping_tables()?;
        self.migrate_branch_history()?;
        self.migrate_session_pull_requests()?;
        // The records are for later questions: a failure to keep them is logged
        // and the open goes on.
        if let Err(err) = records::migrate(&self.conn)
            .and_then(|()| records::repair(&self.conn, &self.worktrees_root.now()))
        {
            crate::logger::warn(&format!(
                "could not bring the worktree and agent records up to date; dux went on \
                 without them: {err:#}"
            ));
        }
        // The slot-tab passes run last, after `agent_tabs` exists; a failure in one
        // aborts the open rather than leaving the workspace unaddressable.
        self.sweep_orphan_agent_tabs()?;
        self.sweep_orphan_minted_branch_renames()?;
        self.sweep_orphan_branch_history()?;
        self.sweep_orphan_pull_request_rows()?;
        self.backfill_slot_tabs()?;
        self.heal_slot_tab_pointers()?;
        self.renumber_tab_positions()?;
        self.copy_agent_run_intent_to_first_tabs()?;
        Ok(())
    }

    /// The `agent_sessions` and `projects` tables, and the project columns added since.
    fn migrate_projects_and_sessions_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            r"
            create table if not exists agent_sessions (
                id text primary key,
                project_id text not null,
                provider text not null,
                source_branch text not null,
                branch_name text not null,
                initial_branch text not null default '',
                branch_provenance text not null default 'created',
                worktree_path text not null,
                title text,
                project_path text,
                status text not null,
                created_at text not null,
                updated_at text not null
            );
            ",
        )?;
        self.conn.execute_batch(
            // quote-ok: SQL text, not a sentence.
            r"
            create table if not exists projects (
                id text primary key,
                path text not null unique,
                name text,
                default_provider text,
                leading_branch text,
                auto_reopen_agents integer,
                startup_command text,
                env text not null default '{}',
                sort_order integer not null default 0,
                created_at text not null,
                updated_at text not null
            );
            ",
        )?;
        ensure_column(&self.conn, "projects", "name", "text")?;
        ensure_column(&self.conn, "projects", "default_provider", "text")?;
        ensure_column(&self.conn, "projects", "leading_branch", "text")?;
        ensure_column(&self.conn, "projects", "auto_reopen_agents", "integer")?;
        ensure_column(&self.conn, "projects", "startup_command", "text")?;
        // quote-ok: SQL text, not a sentence.
        ensure_column(&self.conn, "projects", "env", "text not null default '{}'")?;
        ensure_column(
            &self.conn,
            "projects",
            "sort_order",
            "integer not null default 0",
        )?;
        ensure_column(
            &self.conn,
            "projects",
            "created_at",
            "text not null default ''",
        )?;
        ensure_column(
            &self.conn,
            "projects",
            "updated_at",
            "text not null default ''",
        )?;
        Ok(())
    }

    /// The agent columns that say what an agent is, with the one-time backfills they need.
    fn migrate_session_identity_columns(&self) -> Result<()> {
        ensure_column(&self.conn, "agent_sessions", "title", "text")?;
        // Autocommit, not inside the backfill transaction: a second connection racing
        // this ALTER must get the duplicate-column error `ensure_column` tolerates, not
        // SQLITE_BUSY_SNAPSHOT, which its classifier does not match.
        let initial_branch_added = ensure_column(
            &self.conn,
            "agent_sessions",
            "initial_branch",
            "text not null default ''",
        )?;
        // Defaults to 'created' for existing rows, preserving today's branch cleanup;
        // their true provenance is unknowable, so no other backfill is possible.
        ensure_column(
            &self.conn,
            "agent_sessions",
            "branch_provenance",
            "text not null default 'created'",
        )?;
        // Read before any git column: a folder row stores empty text under `project_id`,
        // the branch columns and `worktree_path`, and read the other way those become a
        // branch named "" and a worktree path a delete would try to remove.
        ensure_column(
            &self.conn,
            "agent_sessions",
            "workspace_kind",
            "text not null default 'managed'",
        )?;
        // The folder a standalone agent runs in; NULL for a managed row, which has no
        // folder as opposed to an empty one.
        ensure_column(&self.conn, "agent_sessions", "folder_path", "text")?;
        // Who made a standalone agent's folder, 'chosen' or 'created'; every row that
        // predates the column is 'chosen', the value under which dux never removes it.
        ensure_column(
            &self.conn,
            "agent_sessions",
            "folder_origin",
            "text not null default 'chosen'",
        )?;
        ensure_column(&self.conn, "agent_sessions", "folder_device", "integer")?;
        ensure_column(&self.conn, "agent_sessions", "folder_inode", "integer")?;
        // The mark in the marker file dux writes into a folder it creates; a 'created'
        // row without one keeps its folder.
        ensure_column(&self.conn, "agent_sessions", "folder_mark", "text")?;
        // Only the backfill UPDATEs are transactional, so a crash rolls them back and
        // the next boot retries; the freeze count is logged only after the commit.
        let frozen_titles = self.backfill_initial_branches(if initial_branch_added {
            InitialBranchColumn::JustAdded
        } else {
            InitialBranchColumn::AlreadyThere
        })?;
        if let Some(frozen) = frozen_titles {
            crate::logger::info(&format!(
                "one-time migration: froze the title of {}",
                count_of(frozen, "legacy session")
            ));
        }
        Ok(())
    }

    /// Freezes the birth branch of every managed row still lacking one and, when
    /// `initial_branch` first appears, the title of every legacy auto-named agent.
    fn backfill_initial_branches(&self, column: InitialBranchColumn) -> Result<Option<usize>> {
        let tx = immediate_tx(&self.conn)?;
        // Self-limiting: a managed row with an empty initial_branch is frozen to its
        // branch name, so this heals rows stranded by a crash and is a no-op once healed.
        // The kind gate keeps folder rows, which have no branch identity, untouched.
        tx.execute(
            "update agent_sessions set initial_branch = branch_name \
             where workspace_kind = 'managed' \
               and (initial_branch = '' or initial_branch is null)",
            [],
        )?;
        // One-time, gated on the first appearance of `initial_branch`: `migrate()` runs
        // on every open, and re-freezing the intentionally NULL title of an auto-named
        // agent would pin it so its display no longer tracks the branch.
        let frozen = if column == InitialBranchColumn::JustAdded {
            // The kind gate matches the backfill above: freezing a standalone row's
            // empty branch name into its title would leave the row with no label at all.
            Some(tx.execute(
                "update agent_sessions set title = branch_name \
                 where workspace_kind = 'managed' and title is null",
                [],
            )?)
        } else {
            None
        };
        tx.commit()?;
        Ok(frozen)
    }

    /// The agent columns for its runtime state: started providers, auto-reopen,
    /// display order, the remembered tab and the session-slot pointer.
    fn migrate_session_state_columns(&self) -> Result<()> {
        ensure_column(&self.conn, "agent_sessions", "project_path", "text")?;
        ensure_column(
            &self.conn,
            "agent_sessions",
            "started_providers",
            "text not null default '[]'",
        )?;
        ensure_column(
            &self.conn,
            "agent_sessions",
            "desired_running",
            "integer not null default 0",
        )?;
        ensure_column(
            &self.conn,
            "agent_sessions",
            "auto_reopen_enabled",
            "integer not null default 1",
        )?;
        // Autocommit for the same duplicate-column reason as `initial_branch`. The
        // backfill numbers positions globally and runs whenever two sessions share one,
        // so a crash between the ALTER and the backfill is retried on the next boot.
        ensure_column(
            &self.conn,
            "agent_sessions",
            "sort_order",
            "integer not null default 0",
        )?;
        self.backfill_session_sort_order()?;
        // A dedicated setter owns this, and `upsert_session` never writes it, so
        // status churn cannot reset the remembered tab.
        ensure_column(&self.conn, "agent_sessions", "last_focused_tab", "text")?;
        // The `agent_tabs` row in the session slot: a pointer, so moving it promotes a
        // sibling. NULL means "not migrated yet"; the backfill and repair passes below
        // close that window on every open, so a session with no usable pointer is a bug.
        ensure_column(&self.conn, "agent_sessions", "slot_tab_id", "text")?;
        Ok(())
    }

    /// The pull request tables: detected, pinned and suppressed, and branch renames.
    fn migrate_pull_request_tables(&self) -> Result<()> {
        self.conn.execute_batch(
            r"
            create table if not exists session_prs (
                session_id text not null,
                pr_number integer not null,
                host text not null default 'github.com',
                owner_repo text not null,
                state text not null default 'OPEN',
                primary key (session_id, pr_number),
                foreign key (session_id) references agent_sessions(id) on delete cascade
            );
            ",
        )?;
        ensure_column(
            &self.conn,
            "session_prs",
            "host",
            "text not null default 'github.com'",
        )?;
        ensure_column(
            &self.conn,
            "session_prs",
            "state",
            "text not null default 'OPEN'",
        )?;
        ensure_column(
            &self.conn,
            "session_prs",
            "title",
            "text not null default ''",
        )?;
        ensure_column(&self.conn, "session_prs", "url", "text not null default ''")?;
        // A manually attached ("pinned") pull request, one row per session. The FK never
        // fires because `PRAGMA foreign_keys` is off, so deletes are explicit; the cached
        // state/title/url render the pin before the first sync.
        self.conn.execute_batch(
            r"
            create table if not exists session_pr_overrides (
                session_id text primary key
                    references agent_sessions(id) on delete cascade,
                host       text not null,
                owner_repo text not null,
                pr_number  integer not null,
                state      text not null default 'OPEN',
                title      text not null default '',
                url        text not null default ''
            );
            ",
        )?;
        // A session whose pull-request autodetection the user switched off by
        // detaching; one row per session, and presence is the whole meaning.
        self.conn.execute_batch(
            r"
            create table if not exists session_pr_suppressions (
                session_id text primary key
                    references agent_sessions(id) on delete cascade
            );
            ",
        )?;
        // The name a dux-minted branch has now after an explicit rename, which tells a
        // renamed branch from one the agent drifted onto after a restart.
        self.conn.execute_batch(
            r"
            create table if not exists session_minted_branch_renames (
                session_id text primary key
                    references agent_sessions(id) on delete cascade,
                branch_name text not null
            );
            ",
        )?;
        Ok(())
    }

    /// The folder dux created for a standalone agent, deleted with it and not yet removed.
    fn migrate_pending_folder_removals_table(&self) -> Result<()> {
        // A folder dux created and deleted with its agent, written in the delete's
        // transaction and cleared when removal ends; a crash leaves it for the next start.
        self.conn.execute_batch(
            r"
            create table if not exists pending_folder_removals (
                session_id text primary key,
                label text not null,
                folder_path text not null,
                folder_device integer not null,
                folder_inode integer not null,
                folder_mark text,
                created_at text not null
            );
            ",
        )?;
        Ok(())
    }

    /// The housekeeping tables: the changes revision, tabs, app state, pending removals and the process registry.
    fn migrate_housekeeping_tables(&self) -> Result<()> {
        // One persisted, strictly-increasing changed-files revision per session, handed
        // out through a single chokepoint; the row goes with the session.
        self.conn.execute_batch(
            r"
            create table if not exists changes_rev (
                session_id text primary key,
                rev integer not null
            );
            ",
        )?;
        self.migrate_agent_tabs_table()?;
        self.migrate_tab_conversations_table()?;
        // A small key/value bag for whole-app derived state shared by both surfaces, so
        // dismissing the what's-new screen in one dismisses it in the other. Per-entity
        // state belongs in its own table.
        self.conn.execute_batch(
            r"
            create table if not exists app_state (
                key text primary key,
                value text not null
            );
            ",
        )?;
        // A worktree removal the user asked for and dux has not finished; the next start
        // finishes what is here, so a crash leaves no worktree or branch unowned.
        self.conn.execute_batch(
            r"
            create table if not exists pending_worktree_removals (
                session_id text primary key,
                label text not null,
                project_id text not null,
                project_path text not null,
                worktree_path text not null,
                source_branch text not null,
                branch_name text not null,
                initial_branch text not null,
                branch_provenance text not null,
                delete_branch integer,
                process_sessions text not null default '',
                process_snapshot text not null default '',
                process_registry text not null default '',
                created_at text not null
            );
            ",
        )?;
        self.migrate_pending_folder_removals_table()?;
        // What was running in those sessions when the delete began, by identity: the only
        // evidence a later start may act on for a session whose leader is gone.
        ensure_column(
            &self.conn,
            "pending_worktree_removals",
            "process_snapshot",
            "text not null default ''",
        )?;
        // The registry slice the removal depends on, owner kinds included (see
        // `crate::process_sessions::RegistrySnapshot`).
        ensure_column(
            &self.conn,
            "pending_worktree_removals",
            "process_registry",
            "text not null default ''",
        )?;
        // What the removal does with the agent's branches (see
        // `crate::branch_history::BranchPlan`); empty on a row an older dux wrote.
        ensure_column(
            &self.conn,
            "pending_worktree_removals",
            "branch_plan",
            "text not null default ''",
        )?;
        // The worktree record this removal marked being removed, and the mark's count,
        // which its settle names; empty when no record was marked.
        ensure_column(
            &self.conn,
            "pending_worktree_removals",
            "worktree_record",
            "integer",
        )?;
        ensure_column(
            &self.conn,
            "pending_worktree_removals",
            "worktree_record_removal",
            "integer",
        )?;
        // A worktree folder a delete could not finish, with the branches kept because of
        // it and its identity, so the worktree manager can offer a confirmed delete.
        self.conn.execute_batch(
            r"
            create table if not exists leftover_worktree_folders (
                path text primary key,
                project_id text not null,
                branches text not null default '',
                branch_provenance text,
                dev integer not null,
                ino integer not null,
                birth_ns integer,
                created_at text not null
            );
            ",
        )?;
        // The folder's birth time, where the filesystem keeps one, so a new
        // folder that reuses the inode is not taken for the old one.
        ensure_column(
            &self.conn,
            "leftover_worktree_folders",
            "birth_ns",
            "integer",
        )?;
        // The process sessions dux started, kept across restarts as one row of the whole
        // registry, replaced atomically on every change.
        self.conn.execute_batch(
            r"
            create table if not exists process_registry (
                id integer primary key check (id = 1),
                body text not null
            );
            ",
        )?;
        Ok(())
    }

    /// One row per provider tab, the agent's first included, named by
    /// `agent_sessions.slot_tab_id`; rows go with the session or its project.
    fn migrate_agent_tabs_table(&self) -> Result<()> {
        self.conn.execute_batch(
            r"
            create table if not exists agent_tabs (
                id text primary key,
                session_id text not null,
                provider text not null,
                sort_order integer not null default 0,
                created_at text not null
            );
            create index if not exists idx_agent_tabs_session on agent_tabs(session_id);
            ",
        )?;
        // Whether the tab was running when dux last stopped, for startup
        // auto-reopen; a stop on purpose or a clean exit clears it.
        ensure_column(
            &self.conn,
            "agent_tabs",
            "desired_running",
            "integer not null default 0",
        )?;
        Ok(())
    }

    /// Which conversation each tab has with each provider it ran; rows go with their tab. `cli` is
    /// the CLI the row was written for, so a provider now running another does not reopen it.
    fn migrate_tab_conversations_table(&self) -> Result<()> {
        self.conn.execute_batch(
            r"
            create table if not exists tab_conversations (
                tab_id text not null,
                provider text not null,
                cli text not null,
                conversation_id text,
                used integer not null default 0,
                continue_once integer not null default 0,
                updated_at text not null,
                primary key (tab_id, provider)
            );
            ",
        )?;
        Ok(())
    }

    /// Drops `agent_tabs` rows whose session is gone, left by an older binary that
    /// deleted sessions without the table; it runs once per open, before the repairs.
    fn sweep_orphan_agent_tabs(&self) -> Result<()> {
        self.conn
            .execute(
                "delete from agent_tabs where session_id not in (select id from agent_sessions)",
                [],
            )
            .context("failed to sweep tab rows whose agent no longer exists")?;
        self.conn
            .execute(
                "delete from tab_conversations where tab_id not in (select id from agent_tabs) \
                 and tab_id not in (select slot_tab_id from agent_sessions \
                 where slot_tab_id is not null)",
                [],
            )
            .context("failed to sweep conversation rows whose tab no longer exists")?;
        Ok(())
    }

    /// Drops rename rows whose session is gone: an older binary deletes sessions
    /// without knowing the table, and an id reused later would inherit the guard.
    fn sweep_orphan_minted_branch_renames(&self) -> Result<()> {
        self.conn
            .execute(
                "delete from session_minted_branch_renames \
                 where session_id not in (select id from agent_sessions)",
                [],
            )
            .context("failed to sweep branch rename rows whose agent no longer exists")?;
        Ok(())
    }

    /// Drop any branch-history row whose session is gone, for the same reason
    /// as [`Self::sweep_orphan_minted_branch_renames`].
    fn sweep_orphan_branch_history(&self) -> Result<()> {
        self.conn
            .execute(
                "delete from session_branch_history \
                 where session_id not in (select id from agent_sessions)",
                [],
            )
            .context("failed to sweep branch history rows whose agent no longer exists")?;
        Ok(())
    }

    /// Drops the pull-request rows, preferences and former branch names whose
    /// session is gone, for the same reason as the rename sweep.
    fn sweep_orphan_pull_request_rows(&self) -> Result<()> {
        for table in [
            "session_pull_requests",
            "session_pr_prefs",
            "session_branch_former_names",
        ] {
            self.conn
                .execute(
                    &format!(
                        "delete from {table} \
                         where session_id not in (select id from agent_sessions)"
                    ),
                    [],
                )
                .with_context(|| {
                    format!("failed to sweep {table} rows whose agent no longer exists")
                })?;
        }
        Ok(())
    }

    /// Every agent's pull requests, sort preference and the names a rename moved a
    /// branch away from, all derived runtime state imported once by the open that
    /// creates the rows table. The tables they replace are left as they were.
    fn migrate_session_pull_requests(&self) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start the pull request migration")?;
        let exists: bool = tx.query_row(
            "select exists(select 1 from sqlite_master \
             where type = 'table' and name = 'session_pull_requests')",
            [],
            |row| row.get(0),
        )?;
        // Created on every open, so a database that has the rows table without these
        // still gets them; only the import is tied to the rows table.
        tx.execute_batch(
            r"
            create table if not exists session_pr_prefs (
                session_id text primary key,
                sort_mode text not null default 'automatic',
                hide_created_before text
            );
            create table if not exists session_branch_former_names (
                session_id text not null,
                branch_name text not null,
                former_name text not null,
                renamed_at text not null,
                primary key (session_id, branch_name, former_name)
            );
            ",
        )?;
        if !exists {
            tx.execute_batch(
                r"
                create table session_pull_requests (
                    session_id text not null,
                    host text not null collate nocase,
                    owner_repo text not null collate nocase,
                    pr_number integer not null,
                    state text not null,
                    is_draft integer not null default 0,
                    title text not null default '',
                    url text not null default '',
                    head_branch text,
                    found integer not null default 0,
                    attached integer not null default 0,
                    hidden integer not null default 0,
                    manual_slot integer,
                    gh_created_at text,
                    gh_updated_at text,
                    gh_closed_at text,
                    gh_merged_at text,
                    first_recorded_at text not null,
                    last_refreshed_at text,
                    primary key (session_id, host, owner_repo, pr_number)
                );
                ",
            )?;
            let now = Utc::now().to_rfc3339();
            // Every pull request dux ever associated, including ones whose remote ref is
            // gone; the first refresh fills in the branch, draft flag and times.
            tx.execute(
                "insert or ignore into session_pull_requests \
                 (session_id, host, owner_repo, pr_number, state, title, url, found, \
                  first_recorded_at) \
                 select session_id, host, owner_repo, pr_number, state, title, url, 1, ?1 \
                 from session_prs",
                params![now],
            )?;
            tx.execute(
                "insert into session_pull_requests \
                 (session_id, host, owner_repo, pr_number, state, title, url, attached, \
                  first_recorded_at) \
                 select session_id, host, owner_repo, pr_number, state, title, url, 1, ?1 \
                 from session_pr_overrides where true \
                 on conflict(session_id, host, owner_repo, pr_number) do update set \
                 attached = 1, state = excluded.state, title = excluded.title, \
                 url = excluded.url",
                params![now],
            )?;
            // An agent whose detection was switched off keeps what it had out
            // of sight, and anything found later that GitHub opened before now.
            tx.execute(
                "update session_pull_requests set hidden = 1 \
                 where found = 1 \
                   and session_id in (select session_id from session_pr_suppressions)",
                [],
            )?;
            tx.execute(
                "insert or ignore into session_pr_prefs (session_id, hide_created_before) \
                 select session_id, ?1 from session_pr_suppressions",
                params![now],
            )?;
        }
        tx.commit()
            .context("failed to commit the pull request migration")?;
        Ok(())
    }

    /// Every branch each agent's worktree has been on, derived runtime state; a start reads
    /// where each points. The table and its seed are one transaction, seeded only by the open that creates
    /// it: `initial_branch` never changes, so seeding again would revive a renamed name.
    fn migrate_branch_history(&self) -> Result<()> {
        let tx =
            immediate_tx(&self.conn).context("failed to start the branch history migration")?;
        let exists: bool = tx.query_row(
            "select exists(select 1 from sqlite_master \
             where type = 'table' and name = 'session_branch_history')",
            [],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(
                r"
                create table session_branch_history (
                    session_id text not null,
                    branch_name text not null,
                    born_here integer not null default 0,
                    identity_unix integer,
                    identity_oid text,
                    tip_oid text,
                    first_seen_at text not null,
                    primary key (session_id, branch_name)
                );
                ",
            )?;
            let now = Utc::now().to_rfc3339();
            // The birth row, under the name a dux rename gave it.
            tx.execute(
                "insert or ignore into session_branch_history \
                 (session_id, branch_name, born_here, first_seen_at) \
                 select s.id, coalesce(r.branch_name, s.initial_branch), 1, ?1 \
                 from agent_sessions s \
                 left join session_minted_branch_renames r on r.session_id = s.id \
                 where s.workspace_kind = 'managed' \
                   and coalesce(r.branch_name, s.initial_branch) <> ''",
                params![now],
            )?;
            tx.execute(
                "insert or ignore into session_branch_history \
                 (session_id, branch_name, born_here, first_seen_at) \
                 select id, branch_name, 0, ?1 from agent_sessions \
                 where workspace_kind = 'managed' and branch_name <> ''",
                params![now],
            )?;
            tx.execute(
                "insert or replace into app_state (key, value) values (?1, '1')",
                params![BRANCH_TIPS_UNREAD_KEY],
            )?;
        }
        tx.commit()
            .context("failed to commit the branch history migration")?;
        Ok(())
    }

    /// The branches the upgrade recorded whose commit no start has read yet:
    /// empty once [`Self::note_branch_tips_read`] noted that all were asked for.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub(crate) fn branches_without_a_tip(&self) -> Result<Vec<UntippedBranch>> {
        if self.app_state(BRANCH_TIPS_UNREAD_KEY)?.is_none() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "select h.session_id, h.branch_name, s.worktree_path, coalesce(s.project_path, '') \
             from session_branch_history h join agent_sessions s on s.id = h.session_id \
             where h.tip_oid is null",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(UntippedBranch {
                session_id: row.get(0)?,
                name: row.get(1)?,
                worktree: row.get(2)?,
                project: row.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read the branches without a commit")
    }

    /// Record that `branch` points at `tip`, unless a commit is recorded already.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn record_first_branch_tip(&self, branch: &UntippedBranch, tip: &str) -> Result<()> {
        self.conn.execute(
            "update session_branch_history set tip_oid = ?3 \
             where session_id = ?1 and branch_name = ?2 and tip_oid is null",
            params![branch.session_id, branch.name, tip],
        )?;
        Ok(())
    }

    /// Note that every branch the upgrade recorded has been asked for its commit.
    pub(crate) fn note_branch_tips_read(&self) {
        if let Err(err) = self.remove_app_state(BRANCH_TIPS_UNREAD_KEY) {
            crate::logger::error(&format!(
                "could not note that the branches' commits are read: {err:#}"
            ));
        }
    }

    /// Record branches an agent's worktree has been on. A name already
    /// recorded keeps its row.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn record_branches_seen(
        &self,
        session_id: &str,
        seen: &[crate::branch_history::SeenBranch],
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let tx = immediate_tx(&self.conn)?;
        for seen in seen.iter().filter(|seen| !seen.name.is_empty()) {
            let unix = seen.identity.as_ref().map(|identity| identity.unix);
            let oid = seen.identity.as_ref().map(|identity| identity.oid.as_str());
            tx.execute(
                "insert or ignore into session_branch_history \
                 (session_id, branch_name, born_here, identity_unix, identity_oid, tip_oid, \
                  first_seen_at) values (?1, ?2, 0, ?3, ?4, ?5, ?6)",
                params![session_id, seen.name, unix, oid, seen.tip, now],
            )?;
            // Moves the tip only while the name still points at the recorded branch: a
            // row with no identity moves only on an identity-less sighting.
            tx.execute(
                "update session_branch_history set tip_oid = ?5 \
                 where session_id = ?1 and branch_name = ?2 and ?5 is not null \
                   and ((identity_oid is null and ?4 is null) \
                        or (identity_oid = ?4 and identity_unix = ?3))",
                params![session_id, seen.name, unix, oid, seen.tip],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Records `name` as the agent's birth branch with the identity of the ref dux
    /// made (`None` when unreadable), replacing any earlier birth row.
    fn set_birth_branch_in(
        conn: &Connection,
        session_id: &str,
        name: &str,
        seen: Option<&crate::branch_history::SeenBranch>,
    ) -> Result<()> {
        let identity = seen.and_then(|seen| seen.identity.as_ref());
        let tip = seen.and_then(|seen| seen.tip.as_deref());
        conn.execute(
            "update session_branch_history set born_here = 0, identity_unix = null, \
             identity_oid = null where session_id = ?1 and born_here = 1",
            params![session_id],
        )?;
        conn.execute(
            "insert into session_branch_history \
             (session_id, branch_name, born_here, identity_unix, identity_oid, tip_oid, \
              first_seen_at) values (?1, ?2, 1, ?3, ?4, ?5, ?6) \
             on conflict(session_id, branch_name) do update set born_here = 1, \
             identity_unix = excluded.identity_unix, \
             identity_oid = excluded.identity_oid, \
             tip_oid = excluded.tip_oid",
            params![
                session_id,
                name,
                identity.map(|identity| identity.unix),
                identity.map(|identity| identity.oid.as_str()),
                tip,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Records the identity of a legacy birth row, read while the worktree is on that
    /// branch; a row that already has one keeps it.
    pub(crate) fn fill_birth_identity(
        &self,
        session_id: &str,
        name: &str,
        identity: &crate::branch_history::BranchIdentity,
    ) -> Result<()> {
        self.conn.execute(
            "update session_branch_history set identity_unix = ?3, identity_oid = ?4 \
             where session_id = ?1 and branch_name = ?2 and born_here = 1 \
               and identity_oid is null",
            params![session_id, name, identity.unix, identity.oid],
        )?;
        Ok(())
    }

    /// A dux rename moved `old` to `new`: the row follows it, birth flag and
    /// identity included, because `git branch -m` keeps the branch's reflog.
    pub(crate) fn rename_history_branch(
        &self,
        session_id: &str,
        old: &str,
        new: &str,
    ) -> Result<()> {
        type Row = (bool, Option<i64>, Option<String>, Option<String>, String);
        let tx = immediate_tx(&self.conn)?;
        let row: Option<Row> = tx
            .query_row(
                "select born_here, identity_unix, identity_oid, tip_oid, first_seen_at \
                 from session_branch_history where session_id = ?1 and branch_name = ?2",
                params![session_id, old],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        if let Some((born_here, unix, oid, tip, first_seen_at)) = row {
            tx.execute(
                "delete from session_branch_history where session_id = ?1 and branch_name = ?2",
                params![session_id, old],
            )?;
            tx.execute(
                "insert into session_branch_history \
                 (session_id, branch_name, born_here, identity_unix, identity_oid, tip_oid, \
                  first_seen_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 on conflict(session_id, branch_name) do update set \
                 born_here = max(born_here, excluded.born_here), \
                 identity_unix = coalesce(excluded.identity_unix, identity_unix), \
                 identity_oid = coalesce(excluded.identity_oid, identity_oid), \
                 tip_oid = coalesce(excluded.tip_oid, tip_oid)",
                params![session_id, new, born_here, unix, oid, tip, first_seen_at],
            )?;
        } else {
            tx.execute(
                "insert or ignore into session_branch_history \
                 (session_id, branch_name, born_here, first_seen_at) values (?1, ?2, 0, ?3)",
                params![session_id, new, Utc::now().to_rfc3339()],
            )?;
        }
        // The branch keeps every name it has had, because GitHub keeps the remote
        // branch under the name it was pushed with; written in this transaction.
        tx.execute(
            "update or ignore session_branch_former_names set branch_name = ?3 \
             where session_id = ?1 and branch_name = ?2",
            params![session_id, old, new],
        )?;
        tx.execute(
            "delete from session_branch_former_names where session_id = ?1 and branch_name = ?2",
            params![session_id, old],
        )?;
        tx.execute(
            "insert or ignore into session_branch_former_names \
             (session_id, branch_name, former_name, renamed_at) values (?1, ?2, ?3, ?4)",
            params![session_id, new, old, Utc::now().to_rfc3339()],
        )?;
        // Renamed back to a name it once had: that name is current, not former.
        tx.execute(
            "delete from session_branch_former_names \
             where session_id = ?1 and branch_name = former_name",
            params![session_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every branch recorded for an agent, the birth branch first.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_branch_history(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::branch_history::BranchHistoryEntry>> {
        Ok(self
            .load_branch_histories(Some(session_id))?
            .remove(session_id)
            .unwrap_or_default())
    }

    /// Every agent's branch list, by session id, each the birth branch first.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_all_branch_histories(
        &self,
    ) -> Result<std::collections::HashMap<String, Vec<crate::branch_history::BranchHistoryEntry>>>
    {
        self.load_branch_histories(None)
    }

    /// The branch lists of one agent, or of every agent for `None`.
    fn load_branch_histories(
        &self,
        session_id: Option<&str>,
    ) -> Result<std::collections::HashMap<String, Vec<crate::branch_history::BranchHistoryEntry>>>
    {
        let mut former: std::collections::HashMap<(String, String), Vec<String>> =
            std::collections::HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "select session_id, branch_name, former_name from session_branch_former_names \
                 where ?1 is null or session_id = ?1 order by renamed_at, former_name",
            )?;
            let rows = stmt.query_map(params![session_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (session, branch, name) = row?;
                former.entry((session, branch)).or_default().push(name);
            }
        }
        let mut stmt = self.conn.prepare(
            "select session_id, branch_name, born_here, identity_unix, identity_oid, tip_oid, \
             first_seen_at from session_branch_history where ?1 is null or session_id = ?1 \
             order by session_id, born_here desc, first_seen_at, branch_name",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            let unix: Option<i64> = row.get(3)?;
            let oid: Option<String> = row.get(4)?;
            let first_seen_at: String = row.get(6)?;
            let session: String = row.get(0)?;
            let name: String = row.get(1)?;
            Ok((
                session,
                crate::branch_history::BranchHistoryEntry {
                    name,
                    born_here: row.get(2)?,
                    identity: unix
                        .zip(oid)
                        .map(|(unix, oid)| crate::branch_history::BranchIdentity { unix, oid }),
                    tip: row.get(5)?,
                    first_seen_at: parse_time(&first_seen_at),
                    former_names: Vec::new(),
                },
            ))
        })?;
        let mut histories: std::collections::HashMap<String, Vec<_>> =
            std::collections::HashMap::new();
        for row in rows {
            let (session, mut entry) = row.context("failed to read an agent's branch history")?;
            entry.former_names = former
                .remove(&(session.clone(), entry.name.clone()))
                .unwrap_or_default();
            histories.entry(session).or_default().push(entry);
        }
        Ok(histories)
    }

    /// Gives every session that predates the slot pointer a MINTED first-tab row
    /// (adopting an existing tab would turn tab 2 into tab 1), one below the current
    /// minimum; idempotent, and renumbering then makes each strip `0..n`.
    fn backfill_slot_tabs(&self) -> Result<()> {
        // Read inside the write transaction: another connection may be migrating the same
        // file, and a list read before its commit would mint a second first tab.
        let tx = immediate_tx(&self.conn).context("failed to start the slot tab migration")?;
        let pending: Vec<(String, String, String)> = {
            let mut stmt = tx.prepare(
                "select id, provider, created_at from agent_sessions \
                 where slot_tab_id is null or trim(slot_tab_id) = ''",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if pending.is_empty() {
            return Ok(());
        }
        let count = pending.len();
        for (session_id, provider, created_at) in pending {
            let tab_id = uuid::Uuid::new_v4().to_string();
            // One below the session's existing minimum, so the minted tab leads the strip
            // and every extra tab keeps its position.
            let sort_order: i64 = tx.query_row(
                "select coalesce(min(sort_order), 1) - 1 from agent_tabs where session_id = ?1",
                params![session_id],
                |row| row.get(0),
            )?;
            tx.execute(
                "insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
                 values (?1, ?2, ?3, ?4, ?5)",
                params![tab_id, session_id, provider, sort_order, created_at],
            )
            .with_context(|| format!("failed to mint the slot tab row for session {session_id}"))?;
            tx.execute(
                "update agent_sessions set slot_tab_id = ?2 where id = ?1",
                params![session_id, tab_id],
            )
            .with_context(|| format!("failed to record the slot tab for session {session_id}"))?;
        }
        tx.commit()
            .context("failed to commit the slot tab migration")?;
        crate::logger::info(&format!(
            "one-time migration: gave {} a stored first tab",
            count_of(count, "session")
        ));
        Ok(())
    }

    /// Turns every session's tab positions into `0..n` in the order the strip showed
    /// before positions existed: the slot tab first, then the rest by display order.
    /// Runs once per database, recorded in `app_state`.
    fn renumber_tab_positions(&self) -> Result<()> {
        // Read inside the write transaction, like the other passes, because another
        // connection may be migrating the same file right now.
        let tx = immediate_tx(&self.conn).context("failed to start the tab position migration")?;
        let done: Option<String> = tx
            .query_row(
                "select value from app_state where key = ?1",
                params![TAB_POSITIONS_KEY],
                |row| row.get(0),
            )
            .optional()?;
        if done.is_some() {
            return Ok(());
        }
        let slots: HashMap<String, String> = {
            let mut stmt = tx.prepare(
                "select id, slot_tab_id from agent_sessions \
                 where slot_tab_id is not null",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut slots = HashMap::new();
            for row in rows {
                let (session, slot): (String, String) = row?;
                slots.insert(session, slot);
            }
            slots
        };
        let tabs: Vec<AgentTab> = {
            let mut stmt = tx.prepare(
                "select id, session_id, provider, sort_order, created_at from agent_tabs",
            )?;
            let rows = stmt.query_map([], read_agent_tab)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut by_session: HashMap<&str, Vec<&AgentTab>> = HashMap::new();
        for tab in &tabs {
            by_session
                .entry(tab.session_id.as_str())
                .or_default()
                .push(tab);
        }
        for (session_id, mut strip) in by_session {
            let slot = slots.get(session_id).map(String::as_str);
            strip.sort_by(|a, b| {
                (Some(b.id.as_str()) == slot)
                    .cmp(&(Some(a.id.as_str()) == slot))
                    .then_with(|| crate::model::tab_display_order(a, b))
            });
            for (position, tab) in strip.iter().enumerate() {
                tx.execute(
                    "update agent_tabs set sort_order = ?2 where id = ?1",
                    params![tab.id, i64::try_from(position).unwrap_or(i64::MAX)],
                )
                .with_context(|| format!("failed to renumber the tabs of session {session_id}"))?;
            }
        }
        tx.execute(
            "insert into app_state(key, value) values(?1, '1')",
            params![TAB_POSITIONS_KEY],
        )?;
        tx.commit()
            .context("failed to commit the tab position migration")?;
        Ok(())
    }

    /// Gives each agent's first tab the agent's `desired_running`, once per
    /// database, recorded in `app_state`; extra tabs keep 0.
    fn copy_agent_run_intent_to_first_tabs(&self) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start the tab run intent copy")?;
        let done: Option<String> = tx
            .query_row(
                "select value from app_state where key = ?1",
                params![TAB_RUN_INTENT_KEY],
                |row| row.get(0),
            )
            .optional()?;
        if done.is_some() {
            return Ok(());
        }
        tx.execute(
            "update agent_tabs set desired_running = 1 where id in \
             (select slot_tab_id from agent_sessions where desired_running = 1)",
            [],
        )
        .context("failed to copy each agent's run intent to its first tab")?;
        tx.execute(
            "insert into app_state(key, value) values(?1, '1')",
            params![TAB_RUN_INTENT_KEY],
        )?;
        tx.commit()
            .context("failed to commit the tab run intent copy")?;
        Ok(())
    }

    /// Rewrites one session's tab positions to `0..n` in `ordered_tab_ids` order, in
    /// one transaction; an id that is not a tab of `session_id` rolls it all back
    /// with [`TabNotOfAgent`].
    pub(crate) fn set_tab_positions(
        &self,
        session_id: &str,
        ordered_tab_ids: &[String],
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start reordering the agent's tabs")?;
        for (position, tab_id) in ordered_tab_ids.iter().enumerate() {
            let changed = tx.execute(
                "update agent_tabs set sort_order = ?3 where id = ?1 and session_id = ?2",
                params![
                    tab_id,
                    session_id,
                    i64::try_from(position).unwrap_or(i64::MAX)
                ],
            )?;
            if changed == 0 {
                return Err(TabNotOfAgent {
                    tab_id: tab_id.clone(),
                    session_id: session_id.to_string(),
                }
                .into());
            }
        }
        tx.commit()
            .context("failed to commit the agent's new tab order")?;
        Ok(())
    }

    /// Each session's slot tab position by session id; the slot tab has no entry in
    /// the engine's extras map, which holds the other tabs' positions.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_slot_tab_positions(&self) -> Result<HashMap<String, i64>> {
        let mut stmt = self.conn.prepare(
            "select t.session_id, t.sort_order \
             from agent_tabs t join agent_sessions s on s.id = t.session_id \
             where t.id = s.slot_tab_id",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut positions = HashMap::new();
        for row in rows {
            let (session, position): (String, i64) = row?;
            positions.insert(session, position);
        }
        Ok(positions)
    }

    /// When each session's slot tab was created, in milliseconds since the epoch, by
    /// session id; duplicate provider labels are numbered by creation.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_slot_tab_created_ms(&self) -> Result<HashMap<String, i64>> {
        let mut stmt = self.conn.prepare(
            "select t.session_id, t.created_at \
             from agent_tabs t join agent_sessions s on s.id = t.session_id \
             where t.id = s.slot_tab_id",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        let mut created = HashMap::new();
        for row in rows {
            let (session, at): (String, String) = row?;
            if let Some(at) = parse_time(&at) {
                created.insert(session, at.timestamp_millis());
            }
        }
        Ok(created)
    }

    /// Repairs a slot pointer that names no tab of its own session, out loud. An
    /// empty pointer mints a first tab; a dangling one adopts the session's oldest
    /// surviving tab, and only a session with no tabs left mints.
    fn heal_slot_tab_pointers(&self) -> Result<()> {
        // Read inside the write transaction, as the backfill's list is.
        let tx = immediate_tx(&self.conn).context("failed to start the slot tab repair")?;
        let dangling: Vec<(String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "select s.id, s.slot_tab_id, s.provider, s.created_at from agent_sessions s \
                 where s.slot_tab_id is not null and trim(s.slot_tab_id) <> '' \
                   and not exists (select 1 from agent_tabs t \
                                   where t.id = s.slot_tab_id and t.session_id = s.id)",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if dangling.is_empty() {
            return Ok(());
        }
        for (session_id, stale, provider, created_at) in dangling {
            let oldest: Option<(String, String)> = tx
                .query_row(
                    "select id, provider from agent_tabs where session_id = ?1 \
                     order by sort_order, created_at limit 1",
                    params![session_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let (tab_id, how) = if let Some((id, adopted_provider)) = oldest {
                // `agent_sessions.provider` mirrors the slot tab and is what a launch
                // reads, so move it with the pointer or the adopted PTY would relaunch
                // the vanished provider.
                tx.execute(
                    "update agent_sessions set provider = ?2 where id = ?1",
                    params![session_id, adopted_provider],
                )
                .with_context(|| {
                    format!(
                        "failed to move the provider mirror to the adopted slot tab \
                         for session {session_id}"
                    )
                })?;
                (id, "its oldest surviving tab")
            } else {
                let tab_id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
                     values (?1, ?2, ?3, 0, ?4)",
                    params![tab_id, session_id, provider, created_at],
                )
                .with_context(|| {
                    format!("failed to mint a replacement slot tab for session {session_id}")
                })?;
                (tab_id, "a freshly minted tab")
            };
            tx.execute(
                "update agent_sessions set slot_tab_id = ?2 where id = ?1",
                params![session_id, tab_id],
            )
            .with_context(|| format!("failed to repair the slot tab for session {session_id}"))?;
            crate::logger::warn(&format!(
                "agent {session_id} pointed at a first tab ({stale}) that no longer exists; \
                 gave the slot to {how} ({tab_id})"
            ));
        }
        tx.commit()
            .context("failed to commit the slot tab repair")?;
        Ok(())
    }

    /// Read one [`app_state`](Self::set_app_state) value.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn app_state(&self, key: &str) -> Result<Option<String>> {
        let mut stmt = self
            .conn
            .prepare("select value from app_state where key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        Ok(match rows.next()? {
            Some(row) => Some(row.get(0)?),
            None => None,
        })
    }

    /// Write one app-wide value, replacing any previous value for the key.
    pub(crate) fn set_app_state(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "insert into app_state(key, value) values(?1, ?2) \
             on conflict(key) do update set value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Every app-wide value whose key starts with `prefix`, as (key, value), in
    /// key order.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub(crate) fn app_states_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "select key, value from app_state where substr(key, 1, length(?1)) = ?1 \
             order by key",
        )?;
        let rows = stmt.query_map(params![prefix], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Add one to the count kept under `key` when it is below `limit`, and say
    /// whether it was; a missing key counts as 0.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn bump_app_counter_below(&self, key: &str, limit: u32) -> Result<bool> {
        if limit == 0 {
            return Ok(false);
        }
        let changed = self.conn.execute(
            "insert into app_state(key, value) values(?1, '1') \
             on conflict(key) do update set value = cast(value as integer) + 1 \
             where cast(value as integer) < ?2",
            params![key, limit],
        )?;
        Ok(changed == 1)
    }

    /// Remove every app-wide value whose key starts with `prefix`, returning how many.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn remove_app_states_with_prefix(&self, prefix: &str) -> Result<usize> {
        let removed = self.conn.execute(
            "delete from app_state where substr(key, 1, length(?1)) = ?1",
            params![prefix],
        )?;
        Ok(removed)
    }

    /// Remove one app-wide value; a missing key is no error.
    pub(crate) fn remove_app_state(&self, key: &str) -> Result<()> {
        self.conn
            .execute("delete from app_state where key = ?1", params![key])?;
        Ok(())
    }

    /// The conversation `tab_id` has with `provider`, or `None` when it has no row.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn tab_conversation(
        &self,
        tab_id: &str,
        provider: &str,
    ) -> Result<Option<TabConversation>> {
        self.conn
            .query_row(
                "select tab_id, provider, cli, conversation_id, used, continue_once \
                 from tab_conversations where tab_id = ?1 and provider = ?2",
                params![tab_id, provider],
                read_tab_conversation,
            )
            .optional()
            .context("failed to read the tab's conversation")
    }

    /// Every tab's conversation rows.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn tab_conversations(&self) -> Result<Vec<TabConversation>> {
        let mut stmt = self.conn.prepare(
            "select tab_id, provider, cli, conversation_id, used, continue_once \
             from tab_conversations order by tab_id, provider",
        )?;
        let rows = stmt.query_map([], read_tab_conversation)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read the tabs' conversations")
    }

    /// Write a tab's conversation row, replacing the one it had for that provider.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn put_tab_conversation(&self, row: &TabConversation) -> Result<()> {
        self.conn
            .execute(
                "insert into tab_conversations \
                 (tab_id, provider, cli, conversation_id, used, continue_once, updated_at) \
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 on conflict(tab_id, provider) do update set cli = excluded.cli, \
                 conversation_id = excluded.conversation_id, used = excluded.used, \
                 continue_once = excluded.continue_once, updated_at = excluded.updated_at",
                params![
                    row.tab_id,
                    row.provider,
                    row.cli,
                    row.conversation_id,
                    row.used,
                    row.continue_once,
                    Utc::now().to_rfc3339()
                ],
            )
            .context("failed to save the tab's conversation")?;
        Ok(())
    }

    /// Remove a tab's conversation row for `provider`, leaving the tab no record of it.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub(crate) fn remove_tab_conversation(&self, tab_id: &str, provider: &str) -> Result<()> {
        self.conn
            .execute(
                "delete from tab_conversations where tab_id = ?1 and provider = ?2",
                params![tab_id, provider],
            )
            .context("failed to remove the tab's conversation")?;
        Ok(())
    }

    /// Gives each agent that ran `provider` before conversations were kept a continue-once row
    /// for its first tab, the first time `provider` is tracked in this database; returns the
    /// rows added.
    ///
    /// # Errors
    ///
    /// Fails when the transaction fails; nothing is written then.
    pub fn seed_continue_once_rows(&self, provider: &str, cli: &str) -> Result<usize> {
        let marker = format!("tab_conversations_seeded:{provider}");
        let tx =
            immediate_tx(&self.conn).context("failed to start keeping earlier conversations")?;
        let done: Option<String> = tx
            .query_row(
                "select value from app_state where key = ?1",
                params![marker],
                |row| row.get(0),
            )
            .optional()?;
        if done.is_some() {
            return Ok(0);
        }
        let firsts: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "select slot_tab_id, started_providers from agent_sessions \
                 where slot_tab_id is not null",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let now = Utc::now().to_rfc3339();
        let mut added = 0;
        for (tab_id, started) in firsts {
            if parse_started_providers(&started)
                .iter()
                .any(|p| p == provider)
            {
                added += tx.execute(
                    "insert into tab_conversations \
                     (tab_id, provider, cli, conversation_id, used, continue_once, updated_at) \
                     values (?1, ?2, ?3, null, 0, 1, ?4) on conflict(tab_id, provider) do nothing",
                    params![tab_id, provider, cli, now],
                )?;
            }
        }
        tx.execute(
            "insert into app_state(key, value) values(?1, '1')",
            params![marker],
        )?;
        tx.commit()
            .context("failed to commit keeping earlier conversations")?;
        Ok(added)
    }

    /// The dux version whose first-load screen the user last saw, or `None` when dux
    /// has never shown one. Shared by both surfaces; see [`crate::first_load`].
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn last_seen_version(&self) -> Result<Option<String>> {
        self.app_state(LAST_SEEN_VERSION_KEY)
    }

    /// Record `version` as seen, so its what's-new screen does not reappear.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn set_last_seen_version(&self, version: &str) -> Result<()> {
        self.set_app_state(LAST_SEEN_VERSION_KEY, version)
    }

    /// This dux's instance id: random, minted on first use and kept as long as this
    /// database. A consistency check only: no auth, trust, ownership or ban decision may read it.
    ///
    /// # Errors
    ///
    /// Fails when the database write or read fails.
    pub fn instance_id(&self) -> Result<String> {
        // Insert-if-absent then read, so two connections minting at once both
        // read the one that won.
        self.conn.execute(
            "insert into app_state(key, value) values(?1, ?2) on conflict(key) do nothing",
            params![INSTANCE_ID_KEY, uuid::Uuid::new_v4().to_string()],
        )?;
        self.app_state(INSTANCE_ID_KEY)?
            .context("the instance id was not stored")
    }

    /// Insert a new extra tab row.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails, a duplicate tab id included.
    pub fn insert_agent_tab(&self, tab: &AgentTab) -> Result<()> {
        self.conn.execute(
            "insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
             values (?1, ?2, ?3, ?4, ?5)",
            params![
                tab.id,
                tab.session_id,
                tab.provider.as_str(),
                tab.sort_order,
                tab.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    /// Test builds only: [`Self::insert_pending_worktree_removal_for`] an agent's delete.
    #[cfg(test)]
    pub(crate) fn insert_pending_worktree_removal(
        &self,
        row: &PendingWorktreeRemoval,
    ) -> Result<()> {
        self.insert_pending_worktree_removal_for(row, WorktreeStateReason::AgentDelete)
    }

    /// Remember a worktree removal the user asked for, until it has finished, and
    /// record in the same transaction that its worktree is being removed, for
    /// `reason`. Replaces an earlier row for the same agent.
    ///
    /// # Errors
    ///
    /// Fails when the row cannot be written, or recording the removal ended the
    /// transaction; nothing is written then.
    pub(crate) fn insert_pending_worktree_removal_for(
        &self,
        row: &PendingWorktreeRemoval,
        reason: WorktreeStateReason,
    ) -> Result<()> {
        let managed = &row.managed;
        let sessions = row
            .process_sessions
            .iter()
            .map(|session| format!("{}:{}:{}", session.sid, session.started_at, session.boot))
            .collect::<Vec<_>>()
            .join(",");
        let tx = immediate_tx(&self.conn)?;
        tx.execute(
            "insert or replace into pending_worktree_removals \
                 (session_id, label, project_id, project_path, worktree_path, source_branch, \
                  branch_name, initial_branch, branch_provenance, delete_branch, \
                  process_sessions, process_snapshot, process_registry, created_at, branch_plan) \
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                row.session_id,
                row.label,
                managed.project_id,
                row.project_path,
                managed.worktree_path,
                managed.source_branch,
                managed.branch_name,
                managed.initial_branch,
                managed.branch_provenance.as_str(),
                // What a dux that predates plans reads if it finishes this removal:
                // its own answer, never NULL, which it would read as "decide by provenance".
                Some(row.branches.old_rule_answer(managed)),
                sessions,
                encode_identities(&row.process_snapshot),
                serde_json::to_string(&row.process_registry)
                    .context("failed to encode a pending removal's processes")?,
                Utc::now().to_rfc3339(),
                row.branches.encode()?,
            ],
        )
        .context("failed to record a pending worktree removal")?;
        let project_name: Option<String> = tx
            .query_row(
                "select name from projects where id = ?1",
                params![managed.project_id],
                |found| found.get(0),
            )
            .optional()?
            .flatten();
        records::keep_going(&tx, "record that a worktree is being removed", |tx| {
            let mark = records::worktree_removing_in(
                tx,
                &self.worktrees_root.now(),
                &NewWorktreeRecord {
                    project: RecordProject {
                        id: &managed.project_id,
                        name: project_name.as_deref(),
                        path: Some(&row.project_path),
                    },
                    path: &managed.worktree_path,
                    path_in_root: None,
                    branch: Some(&managed.branch_name),
                    branch_origin: WorktreeBranchOrigin::of(managed.branch_provenance),
                },
                reason,
            )?;
            let (record, removal) = mark.stored();
            tx.execute(
                "update pending_worktree_removals set worktree_record = ?2, \
                 worktree_record_removal = ?3 where session_id = ?1",
                params![row.session_id, record, removal],
            )?;
            Ok(())
        })?;
        tx.commit()?;
        Ok(())
    }

    /// Record what was running in a pending removal's sessions when its delete
    /// began, by identity.
    pub(crate) fn set_pending_removal_snapshot(
        &self,
        session_id: &str,
        snapshot: &[crate::process_sessions::ProcessIdentity],
    ) -> Result<()> {
        // One read-modify-write in one transaction: the snapshot thread and a leader-exit
        // hook can update the same row from their own connections at the same moment.
        self.immediate(|_| {
            // A union with what is already recorded: survivors written into the
            // row before this snapshot landed must not be lost.
            for mut row in self.load_pending_worktree_removals()? {
                if row.session_id != session_id {
                    continue;
                }
                for identity in snapshot {
                    if !row.process_snapshot.contains(identity) {
                        row.process_snapshot.push(*identity);
                    }
                }
                self.update_pending_removal_evidence(&row)?;
            }
            Ok(())
        })
    }

    /// Replace the saved process registry with `stored`.
    ///
    /// # Errors
    ///
    /// Fails when the registry cannot be encoded or the database write fails.
    pub fn replace_process_registry(
        &self,
        stored: &[crate::process_sessions::StoredSession],
    ) -> Result<()> {
        let body =
            serde_json::to_string(stored).context("failed to encode the process registry")?;
        self.conn
            .execute(
                "insert into process_registry (id, body) values (1, ?1) \
                 on conflict(id) do update set body = excluded.body",
                params![body],
            )
            .context("failed to save the process registry")?;
        Ok(())
    }

    /// The saved process registry; empty when none was saved or it cannot
    /// be read.
    pub(crate) fn load_process_registry(
        &self,
    ) -> Result<Vec<crate::process_sessions::StoredSession>> {
        let body: Option<String> = self
            .conn
            .query_row(
                "select body from process_registry where id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(body
            .and_then(|body| serde_json::from_str(&body).ok())
            .unwrap_or_default())
    }

    /// The saved process registry, where a body that does not parse is an error
    /// rather than the empty registry [`Self::load_process_registry`] answers.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails or the saved body does not parse.
    pub fn load_process_registry_strict(
        &self,
    ) -> Result<Vec<crate::process_sessions::StoredSession>> {
        let body: Option<String> = self
            .conn
            .query_row(
                "select body from process_registry where id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        match body {
            None => Ok(Vec::new()),
            Some(body) => serde_json::from_str(&body)
                .context("the saved process registry is not valid JSON of the expected shape"),
        }
    }

    /// Runs `f` inside one `BEGIN IMMEDIATE` transaction, required for a read-modify-write
    /// another connection may share; a dropped uncommitted transaction rolls back.
    fn immediate<T>(&self, f: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        let tx = immediate_tx(&self.conn)?;
        let value = f(self)?;
        tx.commit()?;
        Ok(value)
    }

    /// Merge `snapshot` into the registry slice of pending removal `session_id`.
    pub(crate) fn merge_pending_removal_registry(
        &self,
        session_id: &str,
        snapshot: &crate::process_sessions::RegistrySnapshot,
    ) -> Result<()> {
        // One read-modify-write in one transaction: the snapshot thread and a leader-exit
        // hook can update the same row from their own connections at the same moment.
        self.immediate(|_| {
            for row in self.load_pending_worktree_removals()? {
                if row.session_id != session_id {
                    continue;
                }
                let mut merged = row.process_registry.clone();
                merged.merge(snapshot);
                // The sessions to end follow the slice: every session in it that
                // is not a standalone agent's, and never one that is.
                let mut row = row;
                for entry in &merged.entries {
                    if entry.standalone {
                        row.process_sessions
                            .retain(|session| *session != entry.session);
                    } else if !row.process_sessions.contains(&entry.session) {
                        row.process_sessions.push(entry.session);
                    }
                }
                // And so does what was recorded running in them.
                for (session, identities) in &merged.survivors {
                    let standalone = merged
                        .entries
                        .iter()
                        .any(|entry| entry.session == *session && entry.standalone);
                    if standalone {
                        continue;
                    }
                    for identity in identities {
                        if !row.process_snapshot.contains(identity) {
                            row.process_snapshot.push(*identity);
                        }
                    }
                }
                self.update_pending_removal_evidence(&row)?;
                self.conn
                    .execute(
                        "update pending_worktree_removals set process_registry = ?2 \
                     where session_id = ?1",
                        params![
                            session_id,
                            serde_json::to_string(&merged)
                                .context("failed to encode a pending removal's processes")?
                        ],
                    )
                    .context("failed to keep a pending removal current")?;
            }
            Ok(())
        })
    }

    fn update_pending_removal_evidence(&self, row: &PendingWorktreeRemoval) -> Result<()> {
        let sessions = row
            .process_sessions
            .iter()
            .map(|session| format!("{}:{}:{}", session.sid, session.started_at, session.boot))
            .collect::<Vec<_>>()
            .join(",");
        self.conn
            .execute(
                "update pending_worktree_removals set process_sessions = ?2, \
                 process_snapshot = ?3 where session_id = ?1",
                params![
                    row.session_id,
                    sessions,
                    encode_identities(&row.process_snapshot)
                ],
            )
            .context("failed to record evidence into a pending removal")?;
        Ok(())
    }

    /// Follow a branch rename into a pending removal, so the removal a later
    /// start finishes deletes the branch by the name it has now.
    pub(crate) fn rename_pending_removal_branch(
        &self,
        session_id: &str,
        old: &str,
        new: &str,
    ) -> Result<()> {
        // One read-modify-write in one transaction: the snapshot thread and a leader-exit
        // hook can update the same row from their own connections at the same moment.
        self.immediate(|_| {
            self.conn
                .execute(
                    "update pending_worktree_removals set \
                 branch_name = case when branch_name = ?2 then ?3 else branch_name end, \
                 initial_branch = case when initial_branch = ?2 then ?3 else initial_branch end \
                 where session_id = ?1",
                    params![session_id, old, new],
                )
                .context("failed to follow a branch rename into a pending removal")?;
            let stored: Option<String> = self
                .conn
                .query_row(
                    "select branch_plan from pending_worktree_removals where session_id = ?1",
                    params![session_id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(stored) = stored.filter(|stored| !stored.is_empty())
                && let Ok(plan) = crate::branch_history::BranchPlan::decode(&stored)
            {
                let renamed = plan.renamed(|name| {
                    if name == old {
                        new.to_string()
                    } else {
                        name.to_string()
                    }
                });
                self.conn.execute(
                    "update pending_worktree_removals set branch_plan = ?2 where session_id = ?1",
                    params![session_id, renamed.encode()?],
                )?;
            }
            Ok(())
        })
    }

    /// Remembers a worktree folder a delete left behind, replacing an earlier row for
    /// the same path. Written only while its project exists; `false` when nothing was written.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn record_leftover_folder(
        &self,
        record: &crate::leftover_folders::LeftoverFolderRecord,
    ) -> Result<bool> {
        let branches = encode_kept_branches(&record.branches);
        let identity = &record.identity;
        let tx = immediate_tx(&self.conn)?;
        let written = tx
            .execute(
                "insert or replace into leftover_worktree_folders \
                 (path, project_id, branches, branch_provenance, dev, ino, birth_ns, created_at) \
                 select ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8 \
                 where exists (select 1 from projects where id = ?2)",
                params![
                    record.path,
                    record.project_id,
                    branches,
                    record.provenance.map(|p| p.as_str()),
                    identity.dev.cast_signed(),
                    identity.ino.cast_signed(),
                    identity.birth_ns,
                    Utc::now().to_rfc3339(),
                ],
            )
            .context("failed to record a left-over worktree folder")?;
        records::keep_going(&tx, "record a worktree folder left behind", |tx| {
            records::worktree_folder_left_behind_in(tx, &self.worktrees_root.now(), &record.path)
        })?;
        tx.commit()?;
        Ok(written > 0)
    }

    /// The left-over folders recorded for `project_id`, by path.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub(crate) fn load_leftover_folders(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::leftover_folders::LeftoverFolderRecord>> {
        self.leftover_folders_where("where project_id = ?1", params![project_id])
    }

    /// Every left-over folder recorded, whatever its project: what a factory
    /// reset reads to delete the branches dux kept with them.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn load_all_leftover_folders(
        &self,
    ) -> Result<Vec<crate::leftover_folders::LeftoverFolderRecord>> {
        self.leftover_folders_where("", params![])
    }

    fn leftover_folders_where(
        &self,
        filter: &str,
        args: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<crate::leftover_folders::LeftoverFolderRecord>> {
        let mut stmt = self.conn.prepare(&format!(
            "select path, project_id, branches, branch_provenance, dev, ino, birth_ns \
             from leftover_worktree_folders {filter} order by path"
        ))?;
        let rows = stmt.query_map(args, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?;
        rows.map(|row| {
            let (path, project_id, branches, provenance, dev, ino, birth_ns) = row?;
            Ok(crate::leftover_folders::LeftoverFolderRecord {
                path,
                project_id,
                branches: decode_kept_branches(
                    &branches,
                    provenance
                        .as_deref()
                        .map(crate::model::BranchProvenance::from_str),
                ),
                provenance: provenance
                    .as_deref()
                    .map(crate::model::BranchProvenance::from_str),
                identity: crate::leftover_folders::FolderIdentity {
                    dev: dev.cast_unsigned(),
                    ino: ino.cast_unsigned(),
                    birth_ns,
                },
            })
        })
        .collect::<Result<Vec<_>>>()
        .context("failed to read left-over worktree folders")
    }

    /// Keeps only `branches` on the left-over record at `path`, whose folder is gone,
    /// while the row is the one for the folder with this identity; the worktree's
    /// record no longer says its folder was left behind.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub(crate) fn keep_only_leftover_branches(
        &self,
        path: &str,
        identity: &crate::leftover_folders::FolderIdentity,
        branches: &[crate::git::KeptBranch],
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        let kept = tx
            .execute(
                "update leftover_worktree_folders set branches = ?5 \
                 where path = ?1 and dev = ?2 and ino = ?3 and birth_ns is ?4",
                params![
                    path,
                    identity.dev.cast_signed(),
                    identity.ino.cast_signed(),
                    identity.birth_ns,
                    encode_kept_branches(branches),
                ],
            )
            .context("failed to keep a left-over folder's branches")?;
        if kept > 0 {
            records::keep_going(&tx, "record that a left-behind folder went", |tx| {
                records::worktree_folder_no_longer_left_behind_in(
                    tx,
                    &self.worktrees_root.now(),
                    path,
                )
            })?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets the left-over folder at `path`, while the row is the one for the folder
    /// with this identity, so a stale listing cannot delete a newer record.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub(crate) fn delete_leftover_folder(
        &self,
        path: &str,
        identity: &crate::leftover_folders::FolderIdentity,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        let forgotten = tx
            .execute(
                "delete from leftover_worktree_folders \
                 where path = ?1 and dev = ?2 and ino = ?3 and birth_ns is ?4",
                params![
                    path,
                    identity.dev.cast_signed(),
                    identity.ino.cast_signed(),
                    identity.birth_ns
                ],
            )
            .context("failed to forget a left-over worktree folder")?;
        if forgotten > 0 {
            records::keep_going(&tx, "record that a left-behind folder went", |tx| {
                records::worktree_folder_no_longer_left_behind_in(
                    tx,
                    &self.worktrees_root.now(),
                    path,
                )
            })?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget a pending worktree removal once it has ended, answering the mark it took on its
    /// worktree's record, and settling that record in the same transaction by `look`: still
    /// present when it found the worktree there, else removed; with no look, the record is
    /// left for whoever settles it by the mark.
    ///
    /// # Errors
    ///
    /// Fails when the row cannot be deleted, or the record's write ended the
    /// transaction; nothing is changed then. A record that cannot be settled
    /// otherwise is logged and the row goes.
    pub fn delete_pending_worktree_removal_settled(
        &self,
        session_id: &str,
        look: Option<WorktreeLook>,
    ) -> Result<Option<RemovalMark>> {
        let tx = immediate_tx(&self.conn)?;
        let mark = tx
            .query_row(
                "select worktree_record, worktree_record_removal from pending_worktree_removals \
                 where session_id = ?1",
                params![session_id],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .and_then(|(record, removal)| Some(RemovalMark::from_stored(record?, removal?)));
        tx.execute(
            "delete from pending_worktree_removals where session_id = ?1",
            params![session_id],
        )
        .context("failed to clear a pending worktree removal")?;
        if let (Some(mark), Some(look)) = (mark, look) {
            records::keep_going(&tx, "settle a removed worktree's record", |tx| {
                records::settle_removal_in(tx, mark, look)
            })?;
        }
        tx.commit()?;
        Ok(mark)
    }

    /// Forget the pending worktree removal of agent `session_id` that found nothing at its
    /// worktree's path, settling the record it marked in the same transaction: still present
    /// while git registers a worktree there, as `registration` says, which the removal left,
    /// else gone, seen missing. Changes no record marked again or settled since.
    ///
    /// # Errors
    ///
    /// Fails when the row cannot be deleted or the record settled; nothing is changed then.
    pub fn delete_pending_worktree_removal_folder_gone(
        &self,
        session_id: &str,
        registration: records::Registration,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        let mark = tx
            .query_row(
                "select worktree_record, worktree_record_removal from pending_worktree_removals \
                 where session_id = ?1",
                params![session_id],
                |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
            )
            .optional()?
            .and_then(|(record, removal)| Some(RemovalMark::from_stored(record?, removal?)));
        tx.execute(
            "delete from pending_worktree_removals where session_id = ?1",
            params![session_id],
        )
        .context("failed to clear a pending worktree removal")?;
        if let Some(mark) = mark {
            records::keep_going(
                &tx,
                "settle the record of a worktree whose folder is gone",
                |tx| records::settle_folder_gone_in(tx, mark, registration),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Forget a pending folder removal once it has ended, whichever way, recording
    /// `fate` with the deleted agent's record in the same transaction.
    ///
    /// # Errors
    ///
    /// Returns an error when the row cannot be deleted or the fate cannot be
    /// recorded; nothing is changed then.
    pub fn delete_pending_folder_removal(
        &self,
        session_id: &str,
        fate: CreatedFolderFate,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        tx.execute(
            "delete from pending_folder_removals where session_id = ?1",
            params![session_id],
        )
        .context("failed to clear a pending folder removal")?;
        records::keep_going(
            &tx,
            "record what became of a deleted agent's folder",
            |tx| records::settle_created_folder(tx, session_id, fate),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every folder removal still waiting to be finished, oldest first.
    ///
    /// # Errors
    ///
    /// Returns an error when the table cannot be read.
    pub fn load_pending_folder_removals(&self) -> Result<Vec<PendingFolderRemoval>> {
        let mut stmt = self.conn.prepare(
            "select session_id, label, folder_path, folder_device, folder_inode, folder_mark \
             from pending_folder_removals order by created_at",
        )?;
        let rows = stmt.query_map([], |row| {
            let device: i64 = row.get(3)?;
            let inode: i64 = row.get(4)?;
            let mark: Option<String> = row.get(5)?;
            let identity = crate::model::DirectoryIdentity {
                device: device.cast_unsigned(),
                inode: inode.cast_unsigned(),
                mark: mark.as_deref().and_then(crate::model::FolderMark::from_hex),
            };
            Ok(PendingFolderRemoval {
                session_id: row.get(0)?,
                label: row.get(1)?,
                path: row.get(2)?,
                identity,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read the pending folder removals")
    }

    /// Every worktree removal still waiting to be finished, oldest first.
    pub(crate) fn load_pending_worktree_removals(&self) -> Result<Vec<PendingWorktreeRemoval>> {
        let mut stmt = self.conn.prepare(
            "select session_id, label, project_id, project_path, worktree_path, source_branch, \
             branch_name, initial_branch, branch_provenance, delete_branch, process_sessions, \
             process_snapshot, process_registry, branch_plan from pending_worktree_removals \
             order by created_at",
        )?;
        let rows = stmt.query_map([], |row| {
            let sessions: String = row.get(10)?;
            let managed = crate::model::ManagedWorkspace {
                project_id: row.get(2)?,
                project_path: None,
                worktree_path: row.get(4)?,
                source_branch: row.get(5)?,
                branch_name: row.get(6)?,
                initial_branch: row.get(7)?,
                branch_provenance: crate::model::BranchProvenance::from_str(
                    &row.get::<_, String>(8)?,
                ),
            };
            let stored_plan: String = row.get(13)?;
            // A row an older dux wrote has no plan, only its one answer; a plan that
            // cannot be read deletes nothing rather than guess.
            let branches = if stored_plan.is_empty() {
                crate::branch_history::BranchPlan::legacy(&managed, None, row.get(9)?)
            } else {
                crate::branch_history::BranchPlan::decode(&stored_plan).unwrap_or_default()
            };
            Ok(PendingWorktreeRemoval {
                session_id: row.get(0)?,
                label: row.get(1)?,
                project_path: row.get(3)?,
                managed,
                branches,
                process_sessions: sessions
                    .split(',')
                    .filter_map(|entry| {
                        let mut fields = entry.split(':');
                        Some(crate::process_sessions::ProcessSession {
                            sid: fields.next()?.parse().ok()?,
                            started_at: fields.next()?.parse().ok()?,
                            // A row written before boots were recorded names
                            // no boot, and is void rather than trusted.
                            boot: fields
                                .next()
                                .and_then(|boot| boot.parse().ok())
                                .unwrap_or(0),
                        })
                    })
                    .collect(),
                process_snapshot: decode_identities(&row.get::<_, String>(11)?),
                // An unreadable or empty slice is empty: what it would have protected is
                // then only what the other two columns say, which never includes a standalone agent's.
                process_registry: serde_json::from_str(&row.get::<_, String>(12)?)
                    .unwrap_or_default(),
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read pending worktree removals")
    }

    /// Remove a single extra tab row (closing an extra tab).
    pub(crate) fn delete_agent_tab(&self, tab_id: &str) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start closing the tab")?;
        tx.execute(
            "delete from tab_conversations where tab_id = ?1",
            params![tab_id],
        )?;
        let affected = tx.execute("delete from agent_tabs where id = ?1", params![tab_id])?;
        tx.commit().context("failed to commit closing the tab")?;
        if affected == 0 {
            crate::logger::warn(&format!(
                "delete_agent_tab affected no rows for {tab_id}: the in-memory tab map and \
                 SQLite may have diverged",
            ));
        }
        Ok(())
    }

    /// Every tab, the slot tab included, in stable creation order. A plain reader:
    /// orphan rows are swept once per open, not on every read.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_agent_tabs(&self) -> Result<Vec<AgentTab>> {
        let mut stmt = self.conn.prepare(
            "select id, session_id, provider, sort_order, created_at \
             from agent_tabs order by session_id, sort_order, created_at",
        )?;
        let rows = stmt.query_map([], read_agent_tab)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Every tab except the one in its session's slot, which is reached through the
    /// session's pointer. Sessions and tabs are joined, so an orphan cannot come out.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_extra_agent_tabs(&self) -> Result<Vec<AgentTab>> {
        let mut stmt = self.conn.prepare(
            "select t.id, t.session_id, t.provider, t.sort_order, t.created_at \
             from agent_tabs t join agent_sessions s on s.id = t.session_id \
             where s.slot_tab_id is null or t.id <> s.slot_tab_id \
             order by t.session_id, t.sort_order, t.created_at",
        )?;
        let rows = stmt.query_map([], read_agent_tab)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Retargets the provider of the tab in a session's slot, and the session's
    /// `provider` mirror with it, so a retarget cannot leave the two disagreeing.
    pub(crate) fn set_slot_provider(
        &self,
        session_id: &str,
        provider: &str,
        updated_at: DateTime<Utc>,
    ) -> Result<()> {
        let tx =
            immediate_tx(&self.conn).context("failed to start retargeting the agent's provider")?;
        tx.execute(
            "update agent_tabs set provider = ?2 where id = \
             (select slot_tab_id from agent_sessions where id = ?1)",
            params![session_id, provider],
        )?;
        tx.execute(
            "update agent_sessions set provider = ?2, updated_at = ?3 where id = ?1",
            params![session_id, provider, updated_at.to_rfc3339()],
        )?;
        tx.commit()
            .context("failed to commit the agent's new provider")?;
        Ok(())
    }

    /// Stage provider rewrites in an uncommitted `IMMEDIATE` transaction so
    /// the caller can write `config.toml` first and drop to roll back on error.
    pub(crate) fn prepare_rewrite_providers<'a>(
        &'a self,
        provider_replacements: &HashMap<String, String>,
        started_renames: &HashMap<String, String>,
        deleted_providers: &HashSet<&str>,
        updated_at: DateTime<Utc>,
    ) -> Result<rusqlite::Transaction<'a>> {
        let tx = immediate_tx(&self.conn).context("failed to begin rewriting providers")?;
        if provider_replacements.is_empty()
            && started_renames.is_empty()
            && deleted_providers.is_empty()
        {
            return Ok(tx);
        }
        let now = updated_at.to_rfc3339();

        if !provider_replacements.is_empty() {
            let project_updates: Vec<(String, String)> = {
                let mut stmt = tx.prepare(
                    "select id, default_provider from projects where default_provider is not null",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut updates = Vec::new();
                for row in rows {
                    let (id, current) = row?;
                    if let Some(next) = provider_replacements.get(&current)
                        && next != &current
                    {
                        updates.push((id, next.clone()));
                    }
                }
                updates
            };
            for (id, next) in project_updates {
                tx.execute(
                    "update projects set default_provider = ?2, updated_at = ?3 where id = ?1",
                    params![id, next, now],
                )?;
            }
        }

        let session_updates: Vec<(String, String, String)> = {
            let mut stmt =
                tx.prepare("select id, provider, started_providers from agent_sessions")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            let mut updates = Vec::new();
            for row in rows {
                let (id, current_provider, raw_started) = row?;
                let next_provider = provider_replacements
                    .get(&current_provider)
                    .cloned()
                    .unwrap_or_else(|| current_provider.clone());
                let current_started = parse_started_providers(&raw_started);
                let next_started =
                    remap_started_providers(&current_started, started_renames, deleted_providers);
                if next_provider != current_provider || next_started != current_started {
                    updates.push((
                        id,
                        next_provider,
                        serialize_started_providers(&next_started),
                    ));
                }
            }
            updates
        };
        for (id, next_provider, next_started) in session_updates {
            tx.execute(
                "update agent_sessions set provider = ?2, started_providers = ?3, updated_at = ?4 \
                 where id = ?1",
                params![id, next_provider, next_started, now],
            )?;
        }

        rewrite_tab_conversation_providers(&tx, started_renames, deleted_providers)?;

        if !provider_replacements.is_empty() {
            let tab_updates: Vec<(String, String)> = {
                let mut stmt = tx.prepare("select id, provider from agent_tabs")?;
                let rows = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                let mut updates = Vec::new();
                for row in rows {
                    let (id, current) = row?;
                    if let Some(next) = provider_replacements.get(&current)
                        && next != &current
                    {
                        updates.push((id, next.clone()));
                    }
                }
                updates
            };
            for (id, next) in tab_updates {
                tx.execute(
                    "update agent_tabs set provider = ?2 where id = ?1",
                    params![id, next],
                )?;
            }
        }

        Ok(tx)
    }

    /// Moves a session's slot to one of its other tabs and deletes the old slot row in
    /// one transaction: pointer and provider mirror move together, the promoted row
    /// keeps its place, and a focus memory naming either tab becomes NULL.
    pub(crate) fn promote_tab_to_slot(
        &self,
        session_id: &str,
        new_slot_tab_id: &str,
        old_slot_tab_id: &str,
        provider: &str,
        updated_at: DateTime<Utc>,
    ) -> Result<()> {
        if new_slot_tab_id == old_slot_tab_id {
            anyhow::bail!(
                "tab {new_slot_tab_id} cannot be promoted over itself: it is already the slot tab \
                 of agent {session_id}"
            );
        }
        let tx = immediate_tx(&self.conn)
            .context("failed to start promoting a tab into the agent's slot")?;
        let owner: Option<String> = tx
            .query_row(
                "select session_id from agent_tabs where id = ?1",
                params![new_slot_tab_id],
                |row| row.get(0),
            )
            .optional()
            .context("failed to read the promoted tab's owning agent")?;
        match owner.as_deref() {
            Some(owner) if owner == session_id => {}
            Some(_) => {
                return Err(crate::answer::Refused::unknown(
                    crate::answer::Subject::Tab,
                    format!("unknown tab {new_slot_tab_id}: it is not a tab of agent {session_id}"),
                )
                .into());
            }
            None => {
                return Err(crate::answer::Refused::unknown(
                    crate::answer::Subject::Tab,
                    format!("unknown tab {new_slot_tab_id}: it cannot take a slot"),
                )
                .into());
            }
        }
        let sessions_updated = tx
            .execute(
                "update agent_sessions set slot_tab_id = ?2, provider = ?3, updated_at = ?4, \
                 last_focused_tab = case when last_focused_tab in (?2, ?5) then null \
                 else last_focused_tab end \
                 where id = ?1",
                params![
                    session_id,
                    new_slot_tab_id,
                    provider,
                    updated_at.to_rfc3339(),
                    old_slot_tab_id,
                ],
            )
            .context("failed to point the agent at its new slot tab")?;
        if sessions_updated == 0 {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::Session,
                format!("unknown agent {session_id}: its slot cannot be moved"),
            )
            .into());
        }
        tx.execute(
            "delete from tab_conversations where tab_id = ?1",
            params![old_slot_tab_id],
        )
        .context("failed to delete the conversations of the tab that was in the agent's slot")?;
        let removed = tx
            .execute(
                "delete from agent_tabs where id = ?1 and session_id = ?2",
                params![old_slot_tab_id, session_id],
            )
            .context("failed to delete the tab that was in the agent's slot")?;
        if removed == 0 {
            crate::logger::warn(&format!(
                "promote_tab_to_slot found no row for the outgoing slot tab {old_slot_tab_id} of \
                 agent {session_id}: the in-memory tab map and SQLite may have diverged",
            ));
        }
        tx.commit()
            .context("failed to commit the agent's new slot tab")?;
        Ok(())
    }

    /// Points a session's slot at another of its tabs, keeping the old one as an extra
    /// and answering its row, in one transaction; either tab must belong to `session_id`.
    pub(crate) fn move_slot_to_tab(
        &self,
        session_id: &str,
        new_slot_tab_id: &str,
        old_slot_tab_id: &str,
        provider: &str,
        last_focused_tab: Option<&str>,
        updated_at: DateTime<Utc>,
    ) -> Result<AgentTab> {
        let tx =
            immediate_tx(&self.conn).context("failed to start moving the agent's first tab")?;
        let owner: Option<String> = tx
            .query_row(
                "select session_id from agent_tabs where id = ?1",
                params![new_slot_tab_id],
                |row| row.get(0),
            )
            .optional()
            .context("failed to read the new first tab's owning agent")?;
        if owner.as_deref() != Some(session_id) {
            return Err(crate::answer::Refused::unknown(
                crate::answer::Subject::Tab,
                format!("unknown tab {new_slot_tab_id}: it is not a tab of agent {session_id}"),
            )
            .into());
        }
        let old_row = tx
            .query_row(
                "select id, session_id, provider, sort_order, created_at from agent_tabs \
                 where id = ?1 and session_id = ?2",
                params![old_slot_tab_id, session_id],
                read_agent_tab,
            )
            .optional()
            .context("failed to read the agent's first tab")?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "the first tab {old_slot_tab_id} of agent {session_id} has no stored row"
                )
            })?;
        let sessions_updated = tx
            .execute(
                "update agent_sessions set slot_tab_id = ?2, provider = ?3, updated_at = ?4, \
                 last_focused_tab = ?6 \
                 where id = ?1 and slot_tab_id = ?5",
                params![
                    session_id,
                    new_slot_tab_id,
                    provider,
                    updated_at.to_rfc3339(),
                    old_slot_tab_id,
                    last_focused_tab,
                ],
            )
            .context("failed to point the agent at its new first tab")?;
        if sessions_updated == 0 {
            anyhow::bail!(
                "agent {session_id} does not have {old_slot_tab_id} as its first tab, so it was \
                 not moved"
            );
        }
        tx.commit()
            .context("failed to commit the agent's new first tab")?;
        Ok(old_row)
    }

    /// Retarget an extra tab's provider (effective on its next launch).
    pub(crate) fn update_agent_tab_provider(&self, tab_id: &str, provider: &str) -> Result<()> {
        let affected = self.conn.execute(
            "update agent_tabs set provider = ?2 where id = ?1",
            params![tab_id, provider],
        )?;
        if affected == 0 {
            crate::logger::warn(&format!(
                "update_agent_tab_provider affected no rows for {tab_id}: the in-memory tab map \
                 and SQLite may have diverged",
            ));
        }
        Ok(())
    }

    /// The largest position among a session's tabs, if any, used to append a new
    /// tab after the existing ones.
    pub(crate) fn max_tab_sort_order(&self, session_id: &str) -> Result<Option<i64>> {
        let value: Option<i64> = self.conn.query_row(
            "select max(sort_order) from agent_tabs where session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        Ok(value)
    }

    /// How many tabs one session has, the slot tab included: every tab is a
    /// row, so this is the number the per-agent cap is compared against directly.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn count_agent_tabs(&self, session_id: &str) -> Result<i64> {
        let count: i64 = self.conn.query_row(
            "select count(*) from agent_tabs where session_id = ?1",
            params![session_id],
            |row| row.get(0),
        )?;
        Ok(count)
    }

    /// Bumps and returns the next changed-files revision for `session_id`, starting at
    /// 1 and strictly increasing; the ordering token web clients apply to GETs and events.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn next_changes_rev(&self, session_id: &str) -> rusqlite::Result<u64> {
        let rev: i64 = self.conn.query_row(
            "insert into changes_rev(session_id, rev) values(?1, 1) \
             on conflict(session_id) do update set rev = rev + 1 returning rev",
            params![session_id],
            |row| row.get(0),
        )?;
        Ok(rev.cast_unsigned())
    }

    /// Inserts or updates a project; a different id at a stored path keeps the stored
    /// id, so sessions stay attached, and refreshes the editable metadata.
    ///
    /// # Errors
    ///
    /// Fails when the database read or write fails.
    pub fn upsert_project(&self, project: &ProjectConfig) -> Result<()> {
        let sort_order = self.next_project_sort_order()?;
        self.upsert_project_at(project, sort_order)
    }

    /// Inserts or updates a project at `sort_order`, keeping the id of a project
    /// already stored at the same path.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn upsert_project_at(&self, project: &ProjectConfig, sort_order: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let updated = self.conn.execute(
            r"
            update projects
            set path = ?2,
                name = ?3,
                default_provider = ?4,
                leading_branch = ?5,
                auto_reopen_agents = ?6,
                startup_command = ?7,
                env = ?8,
                sort_order = ?9,
                updated_at = ?10
            where id = ?1
            ",
            params![
                project.id,
                project.path,
                project.name,
                project.default_provider,
                project.leading_branch,
                project.auto_reopen_agents,
                project.startup_command,
                serialize_project_env(&project.env),
                sort_order,
                now,
            ],
        )?;
        if updated > 0 {
            return Ok(());
        }

        self.conn.execute(
            r"
            insert into projects
                (id, path, name, default_provider, leading_branch, auto_reopen_agents, startup_command, env, sort_order, created_at, updated_at)
            values
                (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
            on conflict(path) do update set
                name=excluded.name,
                default_provider=excluded.default_provider,
                leading_branch=excluded.leading_branch,
                auto_reopen_agents=excluded.auto_reopen_agents,
                startup_command=excluded.startup_command,
                env=excluded.env,
                sort_order=excluded.sort_order,
                updated_at=excluded.updated_at
            ",
            params![
                project.id,
                project.path,
                project.name,
                project.default_provider,
                project.leading_branch,
                project.auto_reopen_agents,
                project.startup_command,
                serialize_project_env(&project.env),
                sort_order,
                now,
            ],
        )?;
        Ok(())
    }

    fn next_project_sort_order(&self) -> Result<i64> {
        self.conn
            .query_row(
                "select coalesce(max(sort_order) + 1, 0) from projects",
                [],
                |row| row.get(0),
            )
            .context("failed to compute next project sort order")
    }

    /// Every stored project, in sort order.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_projects(&self) -> Result<Vec<ProjectConfig>> {
        let mut stmt = self.conn.prepare(
            r"
            select id, path, name, default_provider, leading_branch, auto_reopen_agents, startup_command, env
            from projects
            order by sort_order, name collate nocase, path collate nocase
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ProjectConfig {
                id: row.get(0)?,
                path: row.get(1)?,
                name: row.get(2)?,
                default_provider: row.get(3)?,
                leading_branch: row.get(4)?,
                auto_reopen_agents: row.get(5)?,
                startup_command: row.get(6)?,
                env: deserialize_project_env(row.get::<_, String>(7)?.as_str()),
            })
        })?;

        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Project id to `created_at`, kept out of [`SessionStore::load_projects`] because
    /// it is runtime state that must not reach the config written back to disk.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails; a timestamp that does not parse is left out.
    pub fn load_project_created_ats(
        &self,
    ) -> Result<std::collections::HashMap<String, DateTime<Utc>>> {
        let mut stmt = self.conn.prepare("select id, created_at from projects")?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let created_at: String = row.get(1)?;
            Ok((id, created_at))
        })?;

        let mut map = std::collections::HashMap::new();
        for row in rows {
            let (id, created_at) = row?;
            if let Some(parsed) = parse_time(&created_at) {
                map.insert(id, parsed);
            }
        }
        Ok(map)
    }

    /// Sets or clears a project's default provider.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn update_project_default_provider(
        &self,
        project_id: &str,
        default_provider: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            r"
            update projects
            set default_provider = ?2,
                updated_at = ?3
            where id = ?1
            ",
            params![project_id, default_provider, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// Records the branch a project's new worktrees start from; SQLite only, as the
    /// base is derived state config never carries.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails or no project with `project_id` is
    /// stored.
    pub fn update_project_leading_branch(&self, project_id: &str, branch: &str) -> Result<()> {
        let updated = self.conn.execute(
            r"
            update projects
            set leading_branch = ?2,
                updated_at = ?3
            where id = ?1
            ",
            params![project_id, branch, Utc::now().to_rfc3339()],
        )?;
        // A write that matched no row saved nothing, and must not read as saved.
        if updated == 0 {
            // quote-ok: an internal project id inside a database refusal, not a name the user knows.
            anyhow::bail!("no project with id \"{project_id}\" is stored");
        }
        Ok(())
    }

    pub(crate) fn update_project_auto_reopen(
        &self,
        project_id: &str,
        auto_reopen_agents: Option<bool>,
    ) -> Result<()> {
        self.conn.execute(
            r"
            update projects
            set auto_reopen_agents = ?2,
                updated_at = ?3
            where id = ?1
            ",
            params![project_id, auto_reopen_agents, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub(crate) fn update_project_startup_command(
        &self,
        project_id: &str,
        startup_command: Option<&str>,
    ) -> Result<()> {
        self.conn.execute(
            r"
            update projects
            set startup_command = ?2,
                updated_at = ?3
            where id = ?1
            ",
            params![project_id, startup_command, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// Set (`Some`) or remove (`None`) each variable `changes` names, leaving
    /// the project's others as saved, reading and writing the saved set in one
    /// transaction.
    pub(crate) fn change_project_env(
        &self,
        project_id: &str,
        changes: &BTreeMap<String, Option<String>>,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        let Some(saved) = tx
            .query_row(
                "select env from projects where id = ?1",
                params![project_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(());
        };
        let mut env = deserialize_project_env(&saved);
        apply_env_changes(&mut env, changes);
        tx.execute(
            "update projects set env = ?2, updated_at = ?3 where id = ?1",
            params![
                project_id,
                serialize_project_env(&env),
                Utc::now().to_rfc3339()
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn delete_project(&self, id: &str) -> Result<()> {
        self.conn
            .execute("delete from projects where id = ?1", params![id])?;
        Ok(())
    }

    /// Removes a project and every record belonging to it in one transaction,
    /// returning the deleted session ids. Every statement also scopes on the two
    /// kinds that belong to a project, because a standalone row stores an empty
    /// project id.
    pub(crate) fn remove_project_records(&self, project_id: &str) -> Result<Vec<String>> {
        let tx = immediate_tx(&self.conn)?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare("select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external')")?;
            let rows = stmt.query_map(params![project_id], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()?
        };
        records::keep_going(
            &tx,
            "close the records of a removed project's agents",
            |tx| {
                ids.iter().try_for_each(|id| {
                    records::close_agent_record(tx, id, records::AgentDeletedHow::ProjectRemoved)
                })
            },
        )?;
        tx.execute(
            "delete from session_prs where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        tx.execute(
            "delete from session_pr_overrides where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        tx.execute(
            "delete from session_pr_suppressions where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        tx.execute(
            "delete from session_minted_branch_renames where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        for table in [
            "session_branch_history",
            "session_pull_requests",
            "session_pr_prefs",
            "session_branch_former_names",
        ] {
            tx.execute(
                &format!(
                    "delete from {table} where session_id in \
                     (select id from agent_sessions \
                      where project_id = ?1 and workspace_kind in ('managed', 'external'))"
                ),
                params![project_id],
            )?;
        }
        // Drop the per-session rev counters before the sessions: the subquery resolves
        // their ids while the rows still exist.
        tx.execute(
            "delete from changes_rev where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        // The tabs' conversations go before the tabs, whose ids the subquery reads.
        tx.execute(
            "delete from tab_conversations where tab_id in \
             (select t.id from agent_tabs t join agent_sessions s on s.id = t.session_id \
              where s.project_id = ?1 and s.workspace_kind in ('managed', 'external')) \
             or tab_id in (select slot_tab_id from agent_sessions \
              where project_id = ?1 and workspace_kind in ('managed', 'external') and slot_tab_id is not null)",
            params![project_id],
        )?;
        // Drop the sessions' tab rows before the sessions: the subquery resolves their
        // ids while the parent rows still exist.
        tx.execute(
            "delete from agent_tabs where session_id in \
             (select id from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external'))",
            params![project_id],
        )?;
        tx.execute(
            "delete from agent_sessions where project_id = ?1 and workspace_kind in ('managed', 'external')",
            params![project_id],
        )?;
        // A left-over folder is listed by its project's worktree manager, which
        // goes with the project.
        let leftovers: Vec<String> = {
            let mut stmt =
                tx.prepare("select path from leftover_worktree_folders where project_id = ?1")?;
            let rows = stmt.query_map(params![project_id], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        records::keep_going(
            &tx,
            "record that a removed project's left-behind folders went",
            |tx| {
                leftovers.iter().try_for_each(|path| {
                    records::worktree_folder_no_longer_left_behind_in(
                        tx,
                        &self.worktrees_root.now(),
                        path,
                    )
                })
            },
        )?;
        tx.execute(
            "delete from leftover_worktree_folders where project_id = ?1",
            params![project_id],
        )?;
        tx.execute("delete from projects where id = ?1", params![project_id])?;
        tx.commit()?;
        Ok(ids)
    }

    /// Every agent's pull requests, by session id.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_agent_prs(
        &self,
    ) -> Result<std::collections::HashMap<String, Vec<crate::model::AgentPr>>> {
        let mut stmt = self.conn.prepare(
            r"
            select session_id, host, owner_repo, pr_number, state, is_draft, title, url,
                   head_branch, found, attached, hidden, manual_slot, gh_created_at,
                   gh_updated_at, gh_closed_at, gh_merged_at, first_recorded_at,
                   last_refreshed_at
            from session_pull_requests
            order by session_id, first_recorded_at, host, owner_repo, pr_number
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let host: String = row.get(1)?;
            let owner_repo: String = row.get(2)?;
            let number = row.get::<_, i64>(3)?.cast_unsigned();
            let state: String = row.get(4)?;
            let is_draft: bool = row.get(5)?;
            let time = |index: usize| -> rusqlite::Result<Option<DateTime<Utc>>> {
                Ok(row
                    .get::<_, Option<String>>(index)?
                    .as_deref()
                    .and_then(parse_time))
            };
            let first_recorded_at: String = row.get(17)?;
            Ok((
                row.get::<_, String>(0)?,
                state,
                crate::model::AgentPr {
                    url: normalize_pr_url(row.get(7)?, &host, &owner_repo, number),
                    host,
                    owner_repo,
                    number,
                    state: if is_draft {
                        crate::model::PrState::Draft
                    } else {
                        crate::model::PrState::Open
                    },
                    title: row.get(6)?,
                    head_branch: row.get(8)?,
                    found: row.get(9)?,
                    attached: row.get(10)?,
                    hidden: row.get(11)?,
                    manual_slot: row
                        .get::<_, Option<i64>>(12)?
                        .and_then(|slot| u32::try_from(slot).ok()),
                    gh_created_at: time(13)?,
                    gh_updated_at: time(14)?,
                    gh_closed_at: time(15)?,
                    gh_merged_at: time(16)?,
                    first_recorded_at: parse_time(&first_recorded_at).unwrap_or_default(),
                    last_refreshed_at: time(18)?,
                },
            ))
        })?;
        let mut result: std::collections::HashMap<String, Vec<crate::model::AgentPr>> =
            std::collections::HashMap::new();
        for row in rows {
            let (session_id, state, mut pr) = row?;
            // A state this build does not know is skipped rather than guessed.
            pr.state = match state.as_str() {
                "OPEN" => pr.state,
                "MERGED" => crate::model::PrState::Merged,
                "CLOSED" => crate::model::PrState::Closed,
                _ => continue,
            };
            result.entry(session_id).or_default().push(pr);
        }
        Ok(result)
    }

    /// One agent's pull requests.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_agent_prs_of(&self, session_id: &str) -> Result<Vec<crate::model::AgentPr>> {
        Ok(self
            .load_agent_prs()?
            .remove(session_id)
            .unwrap_or_default())
    }

    fn write_agent_pr(
        conn: &Connection,
        session_id: &str,
        pr: &crate::model::AgentPr,
        write: PrRowWrite,
    ) -> Result<()> {
        let time = |at: Option<DateTime<Utc>>| at.map(|at| at.to_rfc3339());
        let user_flags = match write {
            PrRowWrite::Exact => {
                "found = excluded.found, attached = excluded.attached, \
                 hidden = excluded.hidden, manual_slot = excluded.manual_slot,"
            }
            PrRowWrite::Refresh => "found = found or excluded.found,",
        };
        conn.execute(
            &format!(
                r"
            insert into session_pull_requests
                (session_id, host, owner_repo, pr_number, state, is_draft, title, url,
                 head_branch, found, attached, hidden, manual_slot, gh_created_at,
                 gh_updated_at, gh_closed_at, gh_merged_at, first_recorded_at,
                 last_refreshed_at)
            values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                    ?17, ?18, ?19)
            on conflict(session_id, host, owner_repo, pr_number) do update set
                host = excluded.host,
                owner_repo = excluded.owner_repo,
                state = excluded.state,
                is_draft = excluded.is_draft,
                title = excluded.title,
                url = excluded.url,
                head_branch = excluded.head_branch,
                {user_flags}
                gh_created_at = excluded.gh_created_at,
                gh_updated_at = excluded.gh_updated_at,
                gh_closed_at = excluded.gh_closed_at,
                gh_merged_at = excluded.gh_merged_at,
                last_refreshed_at = excluded.last_refreshed_at
            "
            ),
            params![
                session_id,
                pr.host,
                pr.owner_repo,
                pr.number.cast_signed(),
                pr.state.stored_text(),
                pr.state == crate::model::PrState::Draft,
                pr.title,
                pr.url,
                pr.head_branch,
                pr.found,
                pr.attached,
                pr.hidden,
                pr.manual_slot.map(i64::from),
                time(pr.gh_created_at),
                time(pr.gh_updated_at),
                time(pr.gh_closed_at),
                time(pr.gh_merged_at),
                pr.first_recorded_at.to_rfc3339(),
                time(pr.last_refreshed_at),
            ],
        )?;
        Ok(())
    }

    /// Inserts one of an agent's pull requests, or refreshes what GitHub says about the
    /// stored row while keeping the user's flags, manual slot and first-recorded time.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn upsert_agent_pr(&self, session_id: &str, pr: &crate::model::AgentPr) -> Result<()> {
        Self::write_agent_pr(&self.conn, session_id, pr, PrRowWrite::Refresh)
    }

    /// Makes an agent's pull requests exactly `rows` and its preferences `prefs`, in one
    /// transaction; rows in a state this build cannot read are left alone.
    ///
    /// # Errors
    ///
    /// Fails when a database write fails; nothing is written then.
    pub fn replace_agent_prs(
        &self,
        session_id: &str,
        rows: &[crate::model::AgentPr],
        prefs: &crate::model::PrPrefs,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        // Only the states `load_agent_prs` reads: a row a newer dux wrote in a state
        // this build skips was never in `rows`, so it is not this build's to remove.
        tx.execute(
            "delete from session_pull_requests \
             where session_id = ?1 and state in ('OPEN', 'MERGED', 'CLOSED')",
            params![session_id],
        )?;
        for row in rows {
            Self::write_agent_pr(&tx, session_id, row, PrRowWrite::Exact)?;
        }
        tx.execute(
            "insert into session_pr_prefs (session_id, sort_mode, hide_created_before) \
             values (?1, ?2, ?3) on conflict(session_id) do update set \
             sort_mode = excluded.sort_mode, hide_created_before = excluded.hide_created_before",
            params![
                session_id,
                prefs.sort_mode.stored_text(),
                prefs.hide_created_before.map(|at| at.to_rfc3339()),
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Every agent's pull-request preferences, by session id. An agent with no
    /// row has the defaults.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_pr_prefs(
        &self,
    ) -> Result<std::collections::HashMap<String, crate::model::PrPrefs>> {
        let mut stmt = self
            .conn
            .prepare("select session_id, sort_mode, hide_created_before from session_pr_prefs")?;
        let rows = stmt.query_map([], |row| {
            let mode: String = row.get(1)?;
            let cutoff: Option<String> = row.get(2)?;
            Ok((
                row.get::<_, String>(0)?,
                crate::model::PrPrefs {
                    sort_mode: crate::pr_list::PrSortMode::from_stored(&mode),
                    hide_created_before: cutoff.as_deref().and_then(parse_time),
                },
            ))
        })?;
        rows.collect::<rusqlite::Result<_>>()
            .context("failed to read the pull-request preferences")
    }

    /// Record that an explicit rename moved the branch dux minted for a session
    /// to `branch_name`.
    pub(crate) fn set_minted_branch_rename(
        &self,
        session_id: &str,
        branch_name: &str,
    ) -> Result<()> {
        self.conn.execute(
            "insert into session_minted_branch_renames (session_id, branch_name) values (?1, ?2) \
             on conflict(session_id) do update set branch_name = excluded.branch_name",
            params![session_id, branch_name],
        )?;
        Ok(())
    }

    /// Forget that a session's branch is the one dux minted under a new name:
    /// the agent is on some other branch now.
    pub(crate) fn delete_minted_branch_rename(&self, session_id: &str) -> Result<()> {
        self.conn.execute(
            "delete from session_minted_branch_renames where session_id = ?1",
            params![session_id],
        )?;
        Ok(())
    }

    /// The branch an explicit rename moved `session_id`'s minted branch to, if
    /// one did.
    pub(crate) fn load_minted_branch_rename(&self, session_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "select branch_name from session_minted_branch_renames where session_id = ?1",
                params![session_id],
                |row| row.get::<_, String>(0),
            )
            .optional()?)
    }

    /// Every `(session_id, branch_name)` an explicit rename moved a minted
    /// branch to.
    pub(crate) fn load_minted_branch_renames(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("select session_id, branch_name from session_minted_branch_renames")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Persists a brand-new agent: its session row, its first tab's row and the pointer
    /// between them, in one transaction. Existing sessions go through [`Self::upsert_session`].
    ///
    /// # Errors
    ///
    /// Fails when the transaction cannot start, a write fails or the commit fails; nothing is
    /// written then.
    pub fn create_session(&self, session: &AgentSession) -> Result<()> {
        self.create_session_with_birth(session, None)
    }

    /// [`Self::create_session`], recording the identity of the branch dux made for a
    /// managed agent in the same transaction; `None` records the birth row without one.
    ///
    /// # Errors
    ///
    /// Fails when the transaction cannot start, a write fails or the commit fails; nothing is
    /// written then.
    pub(crate) fn create_session_with_birth(
        &self,
        session: &AgentSession,
        birth_identity: Option<&crate::branch_history::SeenBranch>,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start creating the agent")?;
        tx.execute(
            "insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
             values (?1, ?2, ?3, 0, ?4)",
            params![
                session.slot_tab_id,
                session.id,
                session.provider.as_str(),
                session.created_at.to_rfc3339(),
            ],
        )
        .with_context(|| format!("failed to write the first tab of agent {}", session.id))?;
        Self::upsert_session_in(&tx, session)?;
        records::keep_going(&tx, "record a new agent", |tx| {
            records::record_created_agent(tx, &self.worktrees_root.now(), session)
        })?;
        if let Some(managed) = session.workspace.as_managed()
            && !managed.initial_branch.is_empty()
        {
            Self::set_birth_branch_in(&tx, &session.id, &managed.initial_branch, birth_identity)
                .with_context(|| format!("failed to record the branch of agent {}", session.id))?;
        }
        tx.commit().context("failed to commit the new agent")?;
        Ok(())
    }

    /// Inserts or updates an agent session row, with the name its record follows,
    /// in one transaction.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails; nothing is written then.
    pub fn upsert_session(&self, session: &AgentSession) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start saving the agent")?;
        Self::upsert_session_in(&tx, session)?;
        tx.commit().context("failed to commit the agent")?;
        Ok(())
    }

    /// Records that dux minted this agent's branch itself, after recreating a working
    /// copy whose branch was gone. The one exception to provenance being insert-only,
    /// named for that case so no other caller reaches for it.
    pub(crate) fn record_branch_minted_by_recreate(
        &self,
        session_id: &str,
        branch_name: &str,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        let updated = tx
            .execute(
                "update agent_sessions set branch_provenance = ?2, initial_branch = ?3 \
                 where id = ?1 and workspace_kind = 'managed'",
                params![
                    session_id,
                    crate::model::BranchProvenance::CreatedByDux.as_str(),
                    branch_name,
                ],
            )
            .with_context(|| {
                format!("failed to record the recreated branch of agent {session_id}")
            })?;
        // The birth row moves with it. Its identity is left to the branch-sync
        // poller, which reads it while the recreated worktree is on the branch.
        if updated > 0 {
            Self::set_birth_branch_in(&tx, session_id, branch_name, None)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The body of [`Self::upsert_session`], parameterized over the connection so
    /// [`Self::create_session`] can run it inside its transaction.
    fn upsert_session_in(conn: &Connection, session: &AgentSession) -> Result<()> {
        // Flatten the workspace into the row's columns here, so no SQL below reaches into
        // the enum; a folder row writes empty text into the git columns. An external
        // worktree's path goes in `folder_path` and its `worktree_path` stays empty, so a
        // build that reads the kind as managed skips the row instead of owning the folder.
        let worktree = session.workspace.project_worktree();
        let workspace_kind = session.workspace.kind().as_str();
        let folder_path = stored_folder_path(&session.workspace);
        let project_id = worktree.map_or_default(|w| w.project_id);
        let project_path = worktree.and_then(|w| w.project_path);
        let source_branch = worktree.map_or_default(|w| w.source_branch);
        let branch_name = worktree.map_or_default(|w| w.branch_name);
        let initial_branch = worktree.map_or_default(|w| w.initial_branch);
        let worktree_path = session.workspace.managed_worktree().unwrap_or_default();
        let branch_provenance = stored_branch_provenance(&session.workspace);
        let FolderColumns {
            origin: folder_origin,
            device: folder_device,
            inode: folder_inode,
            mark: folder_mark,
        } = FolderColumns::of(&session.workspace);
        // UPDATE first: status churn re-upserts constantly and must not pay the placement
        // query. Order, branch provenance, folder origin and the slot pointer are INSERT-only:
        // the pointer is identity the read path may hand back as a stand-in, never a real one.
        let updated = conn.execute(
            r"
            update agent_sessions set
                project_path=?2,
                provider=?3,
                source_branch=?4,
                branch_name=?5,
                worktree_path=?6,
                title=?7,
                started_providers=?8,
                desired_running=?9,
                auto_reopen_enabled=?10,
                status=?11,
                updated_at=?12,
                initial_branch=?13,
                workspace_kind=?14,
                folder_path=?15
            where id = ?1
            ",
            params![
                session.id,
                project_path,
                session.provider.as_str(),
                source_branch,
                branch_name,
                worktree_path,
                session.title,
                serialize_started_providers(&session.started_providers),
                session.desired_running,
                session.auto_reopen_enabled,
                session.status.as_str(),
                session.updated_at.to_rfc3339(),
                initial_branch,
                workspace_kind,
                folder_path,
            ],
        )?;
        if updated > 0 {
            records::keep_going(conn, "record an agent's name and branch", |conn| {
                records::follow_agent(conn, session)
            })?;
            return Ok(());
        }
        // A new session lands one above the overall minimum (agents are one global list;
        // a per-project minimum would collide with another project's row).
        let new_sort_order = min_session_sort_order_overall_in(conn)?.unwrap_or(1) - 1;
        conn.execute(
            r"
            insert into agent_sessions
                (id, project_id, project_path, provider, source_branch, branch_name, worktree_path, title, started_providers, desired_running, auto_reopen_enabled, status, sort_order, created_at, updated_at, initial_branch, branch_provenance, workspace_kind, folder_path, slot_tab_id, folder_origin, folder_device, folder_inode, folder_mark)
            values
                (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)
            ",
            params![
                session.id,
                project_id,
                project_path,
                session.provider.as_str(),
                source_branch,
                branch_name,
                worktree_path,
                session.title,
                serialize_started_providers(&session.started_providers),
                session.desired_running,
                session.auto_reopen_enabled,
                session.status.as_str(),
                new_sort_order,
                session.created_at.to_rfc3339(),
                session.updated_at.to_rfc3339(),
                initial_branch,
                branch_provenance,
                workspace_kind,
                folder_path,
                session.slot_tab_id,
                folder_origin,
                folder_device,
                folder_inode,
                folder_mark,
            ],
        )?;
        Ok(())
    }

    /// The smallest `sort_order` assigned to ANY session, or `None` when there
    /// are none: the top of the one global list, where a new agent is placed.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn min_session_sort_order_overall(&self) -> Result<Option<i64>> {
        min_session_sort_order_overall_in(&self.conn)
    }

    /// Assigns a GLOBAL `0..n` order over every session in `ordered_ids` order; the
    /// engine validates that the list is complete, and `updated_at` is left alone.
    pub(crate) fn set_global_session_order(&self, ordered_ids: &[String]) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        {
            let mut stmt = tx.prepare("update agent_sessions set sort_order = ?1 where id = ?2")?;
            for (position, id) in ordered_ids.iter().enumerate() {
                stmt.execute(params![crate::numeric::usize_to_i64_wrapping(position), id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Assigns positions `0..n` to exactly `ordered_ids` over `projects.sort_order`, in
    /// one transaction; the engine validates that the list is the complete project set.
    ///
    /// # Errors
    ///
    /// Fails when the transaction fails; no position changes then.
    pub fn reorder_projects(&self, ordered_ids: &[String]) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        {
            let mut stmt = tx.prepare("update projects set sort_order = ?1 where id = ?2")?;
            for (position, id) in ordered_ids.iter().enumerate() {
                stmt.execute(params![crate::numeric::usize_to_i64_wrapping(position), id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// True when two sessions share a `sort_order`, which the global order never
    /// produces: the fingerprint of a stranded backfill or a legacy per-project numbering.
    fn session_sort_order_needs_backfill(conn: &Connection) -> Result<bool> {
        let has_duplicates: bool = conn.query_row(
            "select exists( \
                 select 1 from agent_sessions \
                 group by sort_order \
                 having count(*) > 1 \
             )",
            [],
            |row| row.get(0),
        )?;
        Ok(has_duplicates)
    }

    /// One-time backfill when sessions share a position, numbering all of them `0..n`
    /// by the legacy `updated_at DESC` order; a no-op otherwise. The check and read
    /// happen inside the write transaction, so another connection's commit is seen.
    fn backfill_session_sort_order(&self) -> Result<()> {
        let tx = immediate_tx(&self.conn)?;
        if !Self::session_sort_order_needs_backfill(&tx)? {
            return Ok(());
        }
        // Global order by the current effective order, so a legacy arrangement is frozen
        // rather than reshuffled and an all-zero table falls back to most recent first.
        let ids: Vec<String> = tx
            .prepare("select id from agent_sessions order by sort_order asc, updated_at desc")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        {
            let mut update =
                tx.prepare("update agent_sessions set sort_order = ?1 where id = ?2")?;
            for (position, id) in ids.iter().enumerate() {
                update.execute(params![crate::numeric::usize_to_i64_wrapping(position), id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Every stored agent session.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_sessions(&self) -> Result<Vec<AgentSession>> {
        let mut stmt = self.conn.prepare(
            r"
            select id, project_id, provider, source_branch, branch_name, worktree_path, title, project_path, started_providers, desired_running, auto_reopen_enabled, status, created_at, updated_at, initial_branch, last_focused_tab, branch_provenance, workspace_kind, folder_path, slot_tab_id, folder_origin, folder_device, folder_inode, folder_mark
            from agent_sessions
            order by sort_order asc, updated_at desc
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let started_providers: String = row.get(8)?;
            let created_at: String = row.get(12)?;
            let updated_at: String = row.get(13)?;
            // The kind column is read FIRST, before any git column: a folder row's empties
            // would otherwise become a branch, a project and a worktree that do not exist.
            let kind = crate::model::AgentWorkspaceKind::from_str(
                row.get::<_, String>(17).unwrap_or_default().as_str(),
            );
            let workspace = match kind {
                crate::model::AgentWorkspaceKind::Managed => {
                    // An empty worktree path is not an agent dux can load: it is where the
                    // provider is spawned, git runs and deletion removes. Skipped loudly.
                    let worktree_path: String = row.get(5)?;
                    if worktree_path.trim().is_empty() {
                        let id: String = row.get(0)?;
                        crate::logger::error(&format!(
                            "skipping session {id}: it is recorded as running in a working copy \
                             dux manages but the row names no worktree, so there is no directory \
                             to run it in"
                        ));
                        return Ok(None);
                    }
                    crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                        project_id: row.get::<_, String>(1).unwrap_or_default(),
                        project_path: row.get(7)?,
                        source_branch: row.get(3)?,
                        branch_name: row.get(4)?,
                        initial_branch: row.get(14)?,
                        branch_provenance: crate::model::BranchProvenance::from_str(
                            row.get::<_, String>(16)?.as_str(),
                        ),
                        worktree_path,
                    })
                }
                crate::model::AgentWorkspaceKind::Folder => {
                    // A folder row's whole identity is its path, so an empty one is skipped
                    // loudly rather than spawned in as an agent whose directory is "".
                    let folder_path = row
                        .get::<_, Option<String>>(18)?
                        .filter(|path| !path.trim().is_empty());
                    let Some(folder_path) = folder_path else {
                        let id: String = row.get(0)?;
                        crate::logger::error(&format!(
                            "skipping session {id}: it is recorded as running in a folder \
                             but the row names no folder, so there is no directory to run it in"
                        ));
                        return Ok(None);
                    };
                    let origin = folder_origin_from_row(row)?;
                    crate::model::AgentWorkspace::Folder(crate::model::FolderWorkspace {
                        folder_path,
                        origin,
                    })
                }
                crate::model::AgentWorkspaceKind::External => {
                    let Some(external) = external_workspace_from_row(row)? else {
                        return Ok(None);
                    };
                    external
                }
            };
            Ok(Some(AgentSession {
                id: row.get(0)?,
                // `migrate()` guarantees a usable pointer before any read; the fallback is
                // for a row from another build and restores the pre-pivot identity.
                slot_tab_id: row
                    .get::<_, Option<String>>(19)?
                    .filter(|id| !id.trim().is_empty())
                    .unwrap_or_else(|| row.get::<_, String>(0).unwrap_or_default()),
                provider: crate::model::ProviderKind::from_str(row.get::<_, String>(2)?.as_str()),
                workspace,
                title: row.get(6)?,
                started_providers: parse_started_providers(&started_providers),
                desired_running: row.get(9)?,
                auto_reopen_enabled: row.get(10)?,
                status: SessionStatus::from_str(row.get::<_, String>(11)?.as_str()),
                created_at: parse_time(&created_at).unwrap_or_else(Utc::now),
                updated_at: parse_time(&updated_at).unwrap_or_else(Utc::now),
                last_focused_tab: row.get(15)?,
            }))
        })?;

        let mut sessions = Vec::new();
        for row in rows {
            // `None` is a row this loader deliberately refused; the reason was
            // logged where it was decided.
            if let Some(session) = row? {
                sessions.push(session);
            }
        }
        Ok(sessions)
    }

    /// Test builds only: runs `sql` on this connection, to reach a state no public
    /// method produces (a value a read cannot take, a trigger that refuses a write).
    ///
    /// # Panics
    ///
    /// Panics when the statements fail.
    #[cfg(any(test, feature = "test-support"))]
    pub fn run_sql_for_tests(&self, sql: &str) {
        self.conn
            .execute_batch(sql)
            .expect("run the test's statements");
    }

    /// Test builds only: make every later session delete fail, as a database
    /// that refuses a write would.
    ///
    /// # Panics
    ///
    /// Panics when the sessions table cannot be renamed aside.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_session_deletes_for_tests(&self) {
        // The table a delete names is moved out of its way, so the delete
        // fails whether or not the session has a row.
        self.conn
            .execute_batch("alter table agent_sessions rename to agent_sessions_refused_by_a_test")
            .expect("move the sessions table aside");
    }

    /// Deletes a session and every row that depends on it, in one transaction.
    ///
    /// # Errors
    ///
    /// Fails when the transaction fails; nothing is deleted then.
    pub fn delete_session(&self, id: &str) -> Result<()> {
        self.delete_session_with_folder_removal(id, None)
    }

    /// [`Self::delete_session`], recording `folder` as a pending removal in the same
    /// transaction: the agent's record goes exactly when the intent to delete its folder is written.
    ///
    /// # Errors
    ///
    /// Returns an error when the session's rows cannot be deleted, the folder
    /// removal cannot be recorded, or closing the agent's record ended the
    /// transaction; nothing is changed then.
    pub fn delete_session_with_folder_removal(
        &self,
        id: &str,
        folder: Option<&PendingFolderRemoval>,
    ) -> Result<()> {
        // Delete the session's rows explicitly: the declared cascades do not fire because
        // `PRAGMA foreign_keys` is off. One transaction leaves all rows or none.
        let tx = immediate_tx(&self.conn)?;
        if let Some(folder) = folder {
            insert_pending_folder_removal(&tx, folder)?;
        }
        records::keep_going(&tx, "close a deleted agent's record", |tx| {
            records::close_agent_record(tx, id, records::AgentDeletedHow::AgentDelete)
        })?;
        tx.execute("delete from session_prs where session_id = ?1", params![id])?;
        tx.execute(
            "delete from session_pr_overrides where session_id = ?1",
            params![id],
        )?;
        tx.execute(
            "delete from session_pr_suppressions where session_id = ?1",
            params![id],
        )?;
        tx.execute(
            "delete from session_minted_branch_renames where session_id = ?1",
            params![id],
        )?;
        for table in [
            "session_branch_history",
            "session_pull_requests",
            "session_pr_prefs",
            "session_branch_former_names",
        ] {
            tx.execute(
                &format!("delete from {table} where session_id = ?1"),
                params![id],
            )?;
        }
        // Drop the per-session changed-files revision counter too, so a deleted
        // session leaves no housekeeping rows behind.
        tx.execute("delete from changes_rev where session_id = ?1", params![id])?;
        // Drop every tab the session owns, its slot tab included, with their
        // conversations.
        tx.execute(
            "delete from tab_conversations where tab_id in \
             (select id from agent_tabs where session_id = ?1) \
             or tab_id in (select slot_tab_id from agent_sessions \
              where id = ?1 and slot_tab_id is not null)",
            params![id],
        )?;
        tx.execute("delete from agent_tabs where session_id = ?1", params![id])?;
        tx.execute("delete from agent_sessions where id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    /// Records whether an agent should be running, for startup auto-reopen.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn set_desired_running(
        &self,
        id: &str,
        desired: crate::model::DesiredRunning,
    ) -> Result<()> {
        self.conn.execute(
            "update agent_sessions set desired_running = ?2, updated_at = ?3 where id = ?1",
            params![id, desired.is_running(), Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// Records whether a tab should be running, for startup auto-reopen.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn set_tab_desired_running(
        &self,
        tab_id: &str,
        desired: crate::model::DesiredRunning,
    ) -> Result<()> {
        self.conn.execute(
            "update agent_tabs set desired_running = ?2 where id = ?1",
            params![tab_id, desired.is_running()],
        )?;
        Ok(())
    }

    /// The tabs that were running when dux last stopped and were not stopped
    /// on purpose.
    ///
    /// # Errors
    ///
    /// Fails when the database read fails.
    pub fn load_tabs_wanted_running(&self) -> Result<HashSet<crate::ids::TabId>> {
        let mut stmt = self
            .conn
            .prepare("select id from agent_tabs where desired_running = 1")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut tabs = HashSet::new();
        for row in rows {
            tabs.insert(crate::ids::TabId::new(row?));
        }
        Ok(tabs)
    }

    /// Persists the remembered last-focused tab; `None` clears it. `updated_at` is left
    /// alone, because a focus change is not a content change and must not reorder the list.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn set_last_focused_tab(&self, id: &str, tab_id: Option<&str>) -> Result<()> {
        self.conn.execute(
            "update agent_sessions set last_focused_tab = ?2 where id = ?1",
            params![id, tab_id],
        )?;
        Ok(())
    }

    /// [`Self::set_last_focused_tab`], but remembers `tab_id` only while it is still one
    /// of the session's extra tabs; `None` always clears.
    ///
    /// # Errors
    ///
    /// Fails when the database write fails.
    pub fn remember_focused_extra_tab(&self, id: &str, tab_id: Option<&str>) -> Result<()> {
        self.conn.execute(
            "update agent_sessions set last_focused_tab = ?2 where id = ?1 and ( \
                 ?2 is null or ( \
                     ?2 is not coalesce(slot_tab_id, '') \
                     and exists (select 1 from agent_tabs where id = ?2 and session_id = ?1)))",
            params![id, tab_id],
        )?;
        Ok(())
    }

    pub(crate) fn set_auto_reopen_enabled(
        &self,
        id: &str,
        auto_reopen: crate::model::AutoReopen,
    ) -> Result<()> {
        let enabled = auto_reopen == crate::model::AutoReopen::Enabled;
        self.conn.execute(
            "update agent_sessions set auto_reopen_enabled = ?2, updated_at = ?3 where id = ?1",
            params![id, enabled, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// Test-only fault injection: drops `agent_sessions` so the next session write
    /// returns an error, verifying DB-first failure semantics.
    #[cfg(test)]
    pub(crate) fn break_sessions_table_for_test(&self) -> Result<()> {
        self.conn
            .execute_batch("drop table if exists agent_sessions;")?;
        Ok(())
    }

    /// Test builds only: store `pr` as a pull request the sync found for its
    /// session, or as one attached to it.
    ///
    /// # Panics
    ///
    /// Panics when the state is not one dux stores, or the write fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_pr_for_tests(&self, pr: &StoredPr, how: SeededPr) {
        let info = crate::gh::reconstruct_pr_from_stored(pr).expect("a state dux stores");
        let key = crate::model::PrKey::new(pr.host.clone(), pr.owner_repo.clone(), pr.pr_number);
        let mut row = self
            .load_agent_prs()
            .expect("read the pull requests")
            .remove(&pr.session_id)
            .unwrap_or_default()
            .into_iter()
            .find(|row| row.is(&key))
            .unwrap_or_else(|| {
                let mut row = crate::model::AgentPr::found(&info, Utc::now());
                row.found = false;
                row
            });
        row.refresh_from(&info);
        match how {
            SeededPr::Found => row.found = true,
            SeededPr::Attached => row.attached = true,
        }
        self.upsert_agent_pr(&pr.session_id, &row)
            .expect("store the pull request");
    }

    /// Test builds only: every pull request attached to an agent, in the
    /// shape the sync reads.
    ///
    /// # Panics
    ///
    /// Panics when the read fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn attached_prs_for_tests(&self) -> Vec<StoredPr> {
        let mut attached: Vec<StoredPr> = self
            .load_agent_prs()
            .expect("read the pull requests")
            .into_iter()
            .flat_map(|(id, rows)| {
                rows.into_iter()
                    .filter(|row| row.attached)
                    .map(move |row| row.to_stored(&id))
            })
            .collect();
        attached.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        attached
    }

    /// Test builds only: each agent's highest-numbered found pull request, in
    /// the shape the sync reads.
    ///
    /// # Panics
    ///
    /// Panics when the read fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn latest_found_prs_for_tests(&self) -> Vec<StoredPr> {
        let mut latest: Vec<StoredPr> = self
            .load_agent_prs()
            .expect("read the pull requests")
            .into_iter()
            .filter_map(|(id, rows)| {
                rows.into_iter()
                    .filter(|row| row.found)
                    .max_by_key(|row| row.number)
                    .map(|row| row.to_stored(&id))
            })
            .collect();
        latest.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        latest
    }

    /// Test builds only: switch an agent's pull-request detection off the way
    /// a detach does, its found pull requests put out of sight.
    ///
    /// # Panics
    ///
    /// Panics when a read or the write fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn seed_detached_for_tests(&self, session_id: &str) {
        let rows: Vec<crate::model::AgentPr> = self
            .load_agent_prs()
            .expect("read the pull requests")
            .remove(session_id)
            .unwrap_or_default()
            .into_iter()
            .map(|mut row| {
                row.hidden = row.found;
                row
            })
            .collect();
        let mut prefs = self
            .load_pr_prefs()
            .expect("read the preferences")
            .remove(session_id)
            .unwrap_or_default();
        prefs.hide_created_before = Some(Utc::now());
        self.replace_agent_prs(session_id, &rows, &prefs)
            .expect("store the detach");
    }

    /// Test builds only: the agents whose pull-request detection is switched
    /// off.
    ///
    /// # Panics
    ///
    /// Panics when the read fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn detached_sessions_for_tests(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .load_pr_prefs()
            .expect("read the preferences")
            .into_iter()
            .filter(|(_, prefs)| prefs.hide_created_before.is_some())
            .map(|(id, _)| id)
            .collect();
        ids.sort();
        ids
    }

    /// Test-only fault injection: drops the `session_pr_prefs` table so the
    /// next preferences read or write returns an error.
    #[cfg(test)]
    pub(crate) fn break_pr_prefs_table_for_test(&self) -> Result<()> {
        self.conn
            .execute_batch("drop table if exists session_pr_prefs;")?;
        Ok(())
    }

    /// Test-only: puts back the table [`Self::break_pr_prefs_table_for_test`]
    /// dropped, empty.
    #[cfg(test)]
    pub(crate) fn restore_pr_prefs_table_for_test(&self) -> Result<()> {
        self.conn.execute_batch(
            "create table if not exists session_pr_prefs (session_id text primary key, \
             sort_mode text not null default 'automatic', hide_created_before text);",
        )?;
        Ok(())
    }
}

fn parse_time(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Set (`Some`) or remove (`None`) in `env` each variable `changes` names.
pub(crate) fn apply_env_changes(
    env: &mut BTreeMap<String, String>,
    changes: &BTreeMap<String, Option<String>>,
) {
    for (name, value) in changes {
        match value {
            Some(value) => {
                env.insert(name.clone(), value.clone());
            }
            // A variable `env` does not set is already as asked, so removing
            // it is not an error and nothing reports it as unknown.
            None => {
                env.remove(name);
            }
        }
    }
}

fn serialize_project_env(env: &BTreeMap<String, String>) -> String {
    serde_json::to_string(env).unwrap_or_else(|_| "{}".to_string())
}

fn deserialize_project_env(value: &str) -> BTreeMap<String, String> {
    serde_json::from_str::<BTreeMap<String, String>>(value).unwrap_or_default()
}

fn serialize_started_providers(started_providers: &[String]) -> String {
    serde_json::to_string(started_providers).unwrap_or_else(|_| "[]".to_string())
}

/// Moves the tabs' conversations to a renamed provider and drops a deleted provider's, in one pass
/// from the old names as `started_providers` is; a renamed row wins over one that kept the name.
fn rewrite_tab_conversation_providers(
    tx: &rusqlite::Transaction<'_>,
    started_renames: &HashMap<String, String>,
    deleted_providers: &HashSet<&str>,
) -> Result<()> {
    let renames: HashMap<&str, &str> = started_renames
        .iter()
        .filter(|(from, to)| from != to)
        .map(|(from, to)| (from.as_str(), to.as_str()))
        .collect();
    let touched: HashSet<&str> = renames
        .keys()
        .chain(renames.values())
        .chain(deleted_providers.iter())
        .copied()
        .collect();
    if touched.is_empty() {
        return Ok(());
    }
    let rows: Vec<(TabConversation, String)> = {
        let mut stmt = tx.prepare(
            "select tab_id, provider, cli, conversation_id, used, continue_once, updated_at \
             from tab_conversations",
        )?;
        let rows = stmt.query_map([], |row| Ok((read_tab_conversation(row)?, row.get(6)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut kept: HashMap<(String, String), (bool, TabConversation, String)> = HashMap::new();
    for (row, updated_at) in rows {
        if !touched.contains(row.provider.as_str())
            || deleted_providers.contains(row.provider.as_str())
        {
            continue;
        }
        let new_name = renames.get(row.provider.as_str()).copied();
        let provider = new_name.unwrap_or(row.provider.as_str()).to_string();
        let key = (row.tab_id.clone(), provider.clone());
        let row = TabConversation { provider, ..row };
        match kept.get(&key) {
            Some((true, _, _)) => {}
            Some((false, _, _)) | None => {
                kept.insert(key, (new_name.is_some(), row, updated_at));
            }
        }
    }
    for provider in &touched {
        tx.execute(
            "delete from tab_conversations where provider = ?1",
            params![provider],
        )?;
    }
    for (_, row, updated_at) in kept.into_values() {
        tx.execute(
            "insert into tab_conversations \
             (tab_id, provider, cli, conversation_id, used, continue_once, updated_at) \
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                row.tab_id,
                row.provider,
                row.cli,
                row.conversation_id,
                row.used,
                row.continue_once,
                updated_at
            ],
        )?;
    }
    Ok(())
}

/// One tab's conversation with one provider, as `tab_conversations` keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabConversation {
    /// The tab.
    pub tab_id: String,
    /// The configured provider's name.
    pub provider: String,
    /// The CLI the row was written for.
    pub cli: String,
    /// The conversation, `None` until known.
    pub conversation_id: Option<String>,
    /// Whether it holds a message, as far as dux knows.
    pub used: bool,
    /// Whether the next start uses the CLI's own "continue" once.
    pub continue_once: bool,
}

fn read_tab_conversation(row: &rusqlite::Row<'_>) -> rusqlite::Result<TabConversation> {
    Ok(TabConversation {
        tab_id: row.get(0)?,
        provider: row.get(1)?,
        cli: row.get(2)?,
        conversation_id: row.get(3)?,
        used: row.get(4)?,
        continue_once: row.get(5)?,
    })
}

fn parse_started_providers(value: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(value).unwrap_or_default()
}

/// Prune deleted providers and rename remaining entries in `started`,
/// preserving order and deduplicating if the target name was already recorded.
pub(crate) fn remap_started_providers<S: std::hash::BuildHasher>(
    started: &[String],
    renames: &HashMap<String, String, S>,
    deleted: &HashSet<&str>,
) -> Vec<String> {
    if renames.is_empty() && deleted.is_empty() {
        return started.to_vec();
    }
    let mut out = Vec::with_capacity(started.len());
    for provider in started {
        if deleted.contains(provider.as_str()) {
            continue;
        }
        let mapped = renames
            .get(provider)
            .cloned()
            .unwrap_or_else(|| provider.clone());
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

pub(crate) fn fallback_pr_url(host: &str, owner_repo: &str, pr_number: u64) -> String {
    let host = if host.trim().is_empty() {
        "github.com"
    } else {
        host
    };
    format!("https://{host}/{owner_repo}/pull/{pr_number}")
}

fn normalize_pr_url(url: String, host: &str, owner_repo: &str, pr_number: u64) -> String {
    if url.trim().is_empty() {
        fallback_pr_url(host, owner_repo, pr_number)
    } else {
        url
    }
}

/// Opens an in-memory session store for tests.
#[cfg(test)]
fn test_store() -> SessionStore {
    SessionStore::open(std::path::Path::new(":memory:")).unwrap()
}

/// Builds a minimal `AgentSession` with the given id, `created_at`, and `updated_at`.
#[cfg(test)]
fn test_session(
    id: &str,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> crate::model::AgentSession {
    crate::model::AgentSession {
        id: id.to_string(),
        slot_tab_id: format!("{id}-slot"),
        provider: crate::model::ProviderKind::new("claude"),
        title: None,
        started_providers: Vec::new(),
        desired_running: false,
        auto_reopen_enabled: true,
        status: SessionStatus::Active,
        created_at,
        updated_at,
        last_focused_tab: None,
        workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
            project_id: "proj".to_string(),
            project_path: None,
            source_branch: "main".to_string(),
            branch_name: format!("branch-{id}"),
            initial_branch: format!("branch-{id}"),
            branch_provenance: crate::model::BranchProvenance::CreatedByDux,
            worktree_path: format!("/tmp/{id}"),
        }),
    }
}

/// Like [`test_session`] but lets the caller pick the project id, for tests
/// that exercise per-project ordering across multiple projects.
#[cfg(test)]
fn test_session_in(
    id: &str,
    project_id: &str,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
) -> crate::model::AgentSession {
    let mut session = test_session(id, created_at, updated_at);
    session
        .workspace
        .as_managed_mut()
        .expect("test_session builds a managed agent")
        .project_id = project_id.to_string();
    session
}

/// Builds an extra-tab row owned by `session_id`.
#[cfg(test)]
fn test_tab(id: &str, session_id: &str, sort_order: i64) -> crate::model::AgentTab {
    crate::model::AgentTab {
        id: id.to_string(),
        session_id: session_id.to_string(),
        provider: crate::model::ProviderKind::new("codex"),
        sort_order,
        created_at: Utc::now(),
    }
}

/// The columns a folder's origin and identity are stored in.
struct FolderColumns {
    origin: &'static str,
    device: Option<i64>,
    inode: Option<i64>,
    mark: Option<String>,
}

impl FolderColumns {
    fn of(workspace: &crate::model::AgentWorkspace) -> Self {
        let (origin, identity) = match workspace {
            crate::model::AgentWorkspace::Managed(_)
            | crate::model::AgentWorkspace::External(_) => ("chosen", None),
            crate::model::AgentWorkspace::Folder(folder) => match folder.origin {
                crate::model::FolderOrigin::Chosen => ("chosen", None),
                crate::model::FolderOrigin::CreatedByDux(identity) => ("created", Some(identity)),
            },
        };
        // SQLite integers are signed; the identity is stored bit for bit.
        Self {
            origin,
            device: identity.map(|identity| identity.device.cast_signed()),
            inode: identity.map(|identity| identity.inode.cast_signed()),
            mark: identity
                .and_then(|identity| identity.mark)
                .map(crate::model::FolderMark::to_hex),
        }
    }
}

/// Write a pending folder removal inside the transaction that deletes its
/// agent's record. Replaces an earlier row for the same agent.
fn insert_pending_folder_removal(
    tx: &rusqlite::Transaction<'_>,
    folder: &PendingFolderRemoval,
) -> Result<()> {
    // SQLite integers are signed; the identity is stored bit for bit.
    let (device, inode) = (
        folder.identity.device.cast_signed(),
        folder.identity.inode.cast_signed(),
    );
    tx.execute(
        "insert or replace into pending_folder_removals \
         (session_id, label, folder_path, folder_device, folder_inode, folder_mark, created_at) \
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            folder.session_id,
            folder.label,
            folder.path,
            device,
            inode,
            folder.identity.mark.map(crate::model::FolderMark::to_hex),
            Utc::now().to_rfc3339(),
        ],
    )
    .context("failed to record the folder to delete with the agent")?;
    Ok(())
}

/// The `folder_path` column of an agent's row: the standalone folder, or the
/// path of a worktree the person made, whose `worktree_path` stays empty.
fn stored_folder_path(workspace: &crate::model::AgentWorkspace) -> Option<&str> {
    match workspace {
        crate::model::AgentWorkspace::Managed(_) => None,
        crate::model::AgentWorkspace::Folder(folder) => Some(folder.folder_path.as_str()),
        crate::model::AgentWorkspace::External(external) => Some(external.worktree_path.as_str()),
    }
}

/// The `branch_provenance` column of an agent's row.
fn stored_branch_provenance(workspace: &crate::model::AgentWorkspace) -> &'static str {
    match workspace {
        crate::model::AgentWorkspace::Managed(managed) => managed.branch_provenance.as_str(),
        crate::model::AgentWorkspace::Folder(_) => "unknown",
        // Never read for this kind; the value under which no build deletes a branch.
        crate::model::AgentWorkspace::External(_) => {
            crate::model::BranchProvenance::Adopted.as_str()
        }
    }
}

/// The workspace of a row of the external kind, or `None`, logged, when the row
/// names no worktree: its path, kept in `folder_path`, is its whole identity.
fn external_workspace_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Option<crate::model::AgentWorkspace>> {
    let worktree_path = row
        .get::<_, Option<String>>(18)?
        .filter(|path| !path.trim().is_empty());
    let Some(worktree_path) = worktree_path else {
        let id: String = row.get(0)?;
        crate::logger::error(&format!(
            "skipping session {id}: it is recorded as running in a worktree you made but \
             the row names no worktree, so there is no directory to run it in"
        ));
        return Ok(None);
    };
    Ok(Some(crate::model::AgentWorkspace::External(
        crate::model::ExternalWorkspace {
            project_id: row.get::<_, String>(1).unwrap_or_default(),
            project_path: row.get(7)?,
            source_branch: row.get(3)?,
            branch_name: row.get(4)?,
            initial_branch: row.get::<_, Option<String>>(14)?.unwrap_or_default(),
            worktree_path,
        },
    )))
}

/// A folder row's origin: only `created` with both numbers present is dux's; an
/// unreadable mark or anything else reads as the user's folder, which dux keeps.
fn folder_origin_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::model::FolderOrigin> {
    let origin: Option<String> = row.get(20)?;
    let device: Option<i64> = row.get(21)?;
    let inode: Option<i64> = row.get(22)?;
    let mark: Option<String> = row.get(23)?;
    let mark = mark.as_deref().and_then(crate::model::FolderMark::from_hex);
    Ok(match (origin.as_deref(), device, inode) {
        (Some("created"), Some(device), Some(inode)) => {
            crate::model::FolderOrigin::CreatedByDux(crate::model::DirectoryIdentity {
                device: device.cast_unsigned(),
                inode: inode.cast_unsigned(),
                mark,
            })
        }
        (Some("created"), ..) => {
            let id: String = row.get(0)?;
            crate::logger::error(&format!(
                "session {id} records a folder dux created but not the folder's identity, so \
                 dux treats the folder as the user's and never deletes it"
            ));
            crate::model::FolderOrigin::Chosen
        }
        _ => crate::model::FolderOrigin::Chosen,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentWorkspace, FolderWorkspace};
    use chrono::Duration;

    fn history_names(store: &SessionStore, id: &str) -> Vec<(String, bool)> {
        store
            .load_branch_history(id)
            .unwrap()
            .into_iter()
            .map(|entry| (entry.name, entry.born_here))
            .collect()
    }

    /// An agent that predates the branch list starts with the two branches
    /// dux already knew, the birth one under the name a dux rename gave it,
    /// and the seed runs once: a later open does not bring a renamed-away
    /// name back.
    #[test]
    fn the_branch_list_is_seeded_once_from_what_an_agent_already_recorded() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sessions.sqlite3");
        let store = SessionStore::open(&path).unwrap();
        let now = Utc::now();
        let mut drifted = test_session("s1", now, now);
        drifted.workspace.as_managed_mut().unwrap().branch_name = "moved".to_string();
        store.upsert_session(&drifted).unwrap();
        let mut renamed = test_session("s2", now, now);
        renamed.workspace.as_managed_mut().unwrap().branch_name = "renamed".to_string();
        store.upsert_session(&renamed).unwrap();
        store.set_minted_branch_rename("s2", "renamed").unwrap();
        store
            .conn
            .execute_batch("drop table session_branch_history")
            .unwrap();
        drop(store);

        let store = SessionStore::open(&path).unwrap();
        assert_eq!(
            history_names(&store, "s1"),
            vec![
                ("branch-s1".to_string(), true),
                ("moved".to_string(), false)
            ]
        );
        assert_eq!(
            history_names(&store, "s2"),
            vec![("renamed".to_string(), true)]
        );
        assert!(
            store.load_branch_history("s1").unwrap()[0]
                .identity
                .is_none(),
            "a seeded birth row cannot vouch for the ref under its name"
        );
        store
            .conn
            .execute(
                "delete from session_branch_history where session_id = 's1'",
                [],
            )
            .unwrap();
        drop(store);
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(history_names(&store, "s1"), Vec::new(), "not seeded again");
    }

    /// A dux rename renames the row in place, birth flag and identity with it.
    #[test]
    fn a_dux_rename_renames_the_branch_list_entry_in_place() {
        let store = test_store();
        let now = Utc::now();
        let session = test_session("s1", now, now);
        let identity = crate::branch_history::BranchIdentity {
            unix: 42,
            oid: "a".repeat(40),
        };
        store
            .create_session_with_birth(
                &session,
                Some(&crate::branch_history::SeenBranch {
                    name: "branch-s1".to_string(),
                    identity: Some(identity.clone()),
                    tip: Some("b".repeat(40)),
                }),
            )
            .unwrap();
        store
            .record_branches_seen(
                "s1",
                &[crate::branch_history::SeenBranch {
                    name: "other".to_string(),
                    identity: None,
                    tip: None,
                }],
            )
            .unwrap();
        store
            .rename_history_branch("s1", "branch-s1", "branch-new")
            .unwrap();
        let history = store.load_branch_history("s1").unwrap();
        assert_eq!(history.len(), 2, "{history:?}");
        assert_eq!(history[0].name, "branch-new");
        assert!(history[0].born_here);
        assert_eq!(history[0].identity.as_ref(), Some(&identity));
        assert!(history[0].first_seen_at.is_some(), "{history:?}");
        assert_eq!(history[0].former_names, vec!["branch-s1".to_string()]);
        // A second rename keeps both earlier names, and a drift onto another
        // branch gives that branch none.
        store
            .rename_history_branch("s1", "branch-new", "branch-c")
            .unwrap();
        store
            .record_branches_seen(
                "s1",
                &[crate::branch_history::SeenBranch {
                    name: "drifted".to_string(),
                    identity: None,
                    tip: None,
                }],
            )
            .unwrap();
        let history = store.load_branch_history("s1").unwrap();
        let former = |name: &str| {
            let mut names = history
                .iter()
                .find(|entry| entry.name == name)
                .unwrap()
                .former_names
                .clone();
            names.sort();
            names
        };
        assert_eq!(
            former("branch-c"),
            vec!["branch-new".to_string(), "branch-s1".to_string()]
        );
        assert_eq!(former("drifted"), Vec::<String>::new());
        store.delete_session("s1").unwrap();
        assert_eq!(store.load_branch_history("s1").unwrap(), Vec::new());
    }

    /// A row recorded with no identity follows an identity-less sighting, but
    /// one carrying a creation entry is the name made again and never moves
    /// the recorded tip.
    #[test]
    fn a_recreated_name_does_not_move_an_identity_less_rows_tip() {
        let store = test_store();
        let now = Utc::now();
        store
            .create_session_with_birth(&test_session("s1", now, now), None)
            .unwrap();
        let seen = |identity, tip: &str| crate::branch_history::SeenBranch {
            name: "spike".to_string(),
            identity,
            tip: Some(tip.to_string()),
        };
        let tip = || {
            store
                .load_branch_history("s1")
                .unwrap()
                .into_iter()
                .find(|entry| entry.name == "spike")
                .and_then(|entry| entry.tip)
        };
        store
            .record_branches_seen("s1", &[seen(None, &"a".repeat(40))])
            .unwrap();
        store
            .record_branches_seen("s1", &[seen(None, &"b".repeat(40))])
            .unwrap();
        assert_eq!(tip(), Some("b".repeat(40)));
        let made_again = crate::branch_history::BranchIdentity {
            unix: 42,
            oid: "c".repeat(40),
        };
        store
            .record_branches_seen("s1", &[seen(Some(made_again), &"d".repeat(40))])
            .unwrap();
        assert_eq!(tip(), Some("b".repeat(40)));
    }

    #[test]
    fn a_panic_inside_an_immediate_transaction_leaves_no_transaction_open() {
        let store = test_store();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<()> = store.immediate(|_| panic!("the closure panicked"));
        }));
        assert!(outcome.is_err());
        assert!(store.conn.is_autocommit());
    }

    /// A kept branch stored before branches carried their own provenance
    /// takes its record's; one stored since keeps its own.
    #[test]
    fn kept_branches_read_their_own_provenance_or_their_records() {
        let decoded = decode_kept_branches(
            "abc feat\ndef attached old\n- - lost",
            Some(crate::model::BranchProvenance::CreatedByDux),
        );
        assert_eq!(
            decoded
                .iter()
                .map(|kept| (kept.name.as_str(), kept.oid.as_deref(), kept.provenance))
                .collect::<Vec<_>>(),
            [
                (
                    "feat",
                    Some("abc"),
                    Some(crate::model::BranchProvenance::CreatedByDux)
                ),
                (
                    "old",
                    Some("def"),
                    Some(crate::model::BranchProvenance::AttachedExisting)
                ),
                ("lost", None, None),
            ]
        );
        assert_eq!(
            decode_kept_branches(&encode_kept_branches(&decoded), None),
            decoded
        );
    }

    #[test]
    fn a_pending_worktree_removal_round_trips_until_it_is_cleared() {
        let store = SessionStore::open(std::path::Path::new(":memory:")).expect("store");
        let row = PendingWorktreeRemoval {
            session_id: "a1".to_string(),
            label: "feat".to_string(),
            project_path: "/repo".to_string(),
            managed: crate::model::ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "feat".to_string(),
                initial_branch: "feat-0".to_string(),
                branch_provenance: crate::model::BranchProvenance::AttachedExisting,
                worktree_path: "/wt/feat".to_string(),
            },
            branches: crate::branch_history::BranchPlan::default(),
            process_sessions: vec![
                crate::process_sessions::ProcessSession {
                    sid: 41,
                    started_at: 1_700_000_000,
                    boot: 7,
                },
                crate::process_sessions::ProcessSession {
                    sid: 42,
                    started_at: 1_700_000_001,
                    boot: 7,
                },
            ],
            process_snapshot: vec![crate::process_sessions::ProcessIdentity {
                pid: 43,
                start_time: 1_700_000_002,
                boot: crate::process_sessions::current_boot(),
            }],
            process_registry: crate::process_sessions::RegistrySnapshot {
                entries: vec![crate::process_sessions::RegistryEntry {
                    session: crate::process_sessions::ProcessSession {
                        sid: 44,
                        started_at: 1_700_000_003,
                        boot: 7,
                    },
                    folder: std::path::PathBuf::from("/wt/feat/frontend"),
                    standalone: true,
                }],
                survivors: Vec::new(),
            },
        };
        store.insert_pending_worktree_removal(&row).expect("insert");
        assert_eq!(
            store.load_pending_worktree_removals().unwrap(),
            vec![row.clone()]
        );
        store
            .rename_pending_removal_branch("a1", "feat", "feat-renamed")
            .expect("rename");
        let loaded = store.load_pending_worktree_removals().unwrap();
        assert_eq!(loaded[0].managed.branch_name, "feat-renamed");
        assert_eq!(
            loaded[0].managed.initial_branch, "feat-0",
            "only the renamed one moves"
        );
        store
            .delete_pending_worktree_removal_settled("a1", None)
            .expect("delete");
        assert_eq!(
            store.load_pending_worktree_removals().unwrap(),
            Vec::<PendingWorktreeRemoval>::new()
        );
    }

    #[test]
    fn a_merged_removal_registry_ends_only_the_sessions_that_are_not_standalone() {
        use crate::process_sessions::{
            ProcessIdentity, ProcessSession, RegistryEntry, RegistrySnapshot,
        };

        let store = test_store();
        let agent = ProcessSession {
            sid: 41,
            started_at: 1_700_000_000,
            boot: 7,
        };
        let standalone_agent = ProcessSession {
            sid: 42,
            started_at: 1_700_000_001,
            boot: 7,
        };
        let row = PendingWorktreeRemoval {
            session_id: "a1".to_string(),
            label: "feat".to_string(),
            project_path: "/repo".to_string(),
            managed: crate::model::ManagedWorkspace {
                project_id: "p1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "feat".to_string(),
                initial_branch: "feat-0".to_string(),
                branch_provenance: crate::model::BranchProvenance::AttachedExisting,
                worktree_path: "/wt/feat".to_string(),
            },
            branches: crate::branch_history::BranchPlan::default(),
            process_sessions: vec![agent, standalone_agent],
            process_snapshot: Vec::new(),
            process_registry: RegistrySnapshot::default(),
        };
        store.insert_pending_worktree_removal(&row).expect("insert");
        let agent_survivor = ProcessIdentity {
            pid: 51,
            start_time: 1_700_000_002,
            boot: crate::process_sessions::current_boot(),
        };
        let standalone_survivor = ProcessIdentity {
            pid: 52,
            start_time: 1_700_000_003,
            boot: crate::process_sessions::current_boot(),
        };
        let snapshot = RegistrySnapshot {
            entries: vec![
                RegistryEntry {
                    session: agent,
                    folder: std::path::PathBuf::from("/wt/feat"),
                    standalone: false,
                },
                RegistryEntry {
                    session: standalone_agent,
                    folder: std::path::PathBuf::from("/home/ada/scratch"),
                    standalone: true,
                },
            ],
            survivors: vec![
                (agent, vec![agent_survivor]),
                (standalone_agent, vec![standalone_survivor]),
            ],
        };
        store
            .merge_pending_removal_registry("a1", &snapshot)
            .expect("merge");
        let loaded = store.load_pending_worktree_removals().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].process_sessions,
            vec![agent],
            "a standalone agent's session is left out of the list a resumed removal ends"
        );
        assert_eq!(
            loaded[0].process_snapshot,
            vec![agent_survivor],
            "a survivor's identities are added; a standalone one's are not"
        );
    }

    fn standalone_session(id: &str, folder: &str) -> AgentSession {
        let now = Utc::now();
        AgentSession {
            id: id.to_string(),
            slot_tab_id: format!("{id}-slot"),
            provider: crate::model::ProviderKind::new("claude"),
            workspace: AgentWorkspace::Folder(FolderWorkspace::chosen(folder.to_string())),
            title: Some(format!("{id} title")),
            started_providers: Vec::new(),
            desired_running: true,
            auto_reopen_enabled: true,
            status: SessionStatus::Active,
            created_at: now,
            updated_at: now,
            last_focused_tab: None,
        }
    }

    fn sample_project_row(id: &str, path: &str) -> ProjectConfig {
        ProjectConfig {
            id: id.to_string(),
            path: path.to_string(),
            name: Some(id.to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
        }
    }

    fn temp_store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        (dir, store)
    }

    /// The row's git columns hold empty text for a standalone agent (the
    /// schema's `project_id` is NOT NULL and the rest predate this feature), so
    /// the load path must decide the SHAPE off the kind column BEFORE any git
    /// field is believed. If it did not, the empties would come back as facts:
    /// a branch named "", a project id that matches nothing, and a worktree
    /// path of "" that some delete path would try to remove.
    #[test]
    fn a_standalone_row_round_trips_as_a_folder_and_never_as_empty_git_fields() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();

        let loaded = store.load_sessions().unwrap();
        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert_eq!(session.folder_path(), Some("/home/someone/notes"));
        assert_eq!(session.branch_name(), None);
        assert_eq!(session.project_id(), None);
        assert_eq!(session.managed_worktree(), None);
        assert_eq!(session.branch_provenance(), None);
        assert_eq!(session.directory(), "/home/someone/notes");
    }

    fn created_folder_session(id: &str, folder: &str) -> AgentSession {
        let mut session = standalone_session(id, folder);
        session.workspace = AgentWorkspace::Folder(FolderWorkspace {
            folder_path: folder.to_string(),
            origin: crate::model::FolderOrigin::CreatedByDux(crate::model::DirectoryIdentity {
                device: u64::MAX - 1,
                inode: 4242,
                mark: Some(crate::model::FolderMark([0x5a; 16])),
            }),
        });
        session
    }

    /// A folder dux created is remembered as such, with its identity, across
    /// a restart (a fresh store over the same file) and across a rename.
    #[test]
    fn a_created_folder_keeps_its_origin_across_a_restart_and_a_rename() {
        let (dir, store) = temp_store();
        let mut session = created_folder_session("sa1", "/home/someone/.config/dux/agents/otter");
        store.upsert_session(&session).unwrap();
        session.title = Some("renamed".to_string());
        store.upsert_session(&session).unwrap();
        drop(store);

        let reopened = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        let loaded = reopened.load_sessions().unwrap();
        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert_eq!(session.title.as_deref(), Some("renamed"));
        assert_eq!(
            session.workspace.folder_removal_right(),
            crate::model::FolderRemovalRight::CreatedByDux {
                path: "/home/someone/.config/dux/agents/otter",
                identity: crate::model::DirectoryIdentity {
                    device: u64::MAX - 1,
                    inode: 4242,
                    mark: Some(crate::model::FolderMark([0x5a; 16])),
                },
            }
        );
    }

    /// The origin is written once, at creation: a later save that claims dux
    /// created a folder the user chose changes nothing on disk.
    #[test]
    fn a_later_save_cannot_turn_a_chosen_folder_into_one_dux_created() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        store
            .upsert_session(&created_folder_session("sa1", "/home/someone/notes"))
            .unwrap();
        let loaded = store.load_sessions().unwrap();
        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert!(!session.workspace.folder_created_by_dux());
    }

    /// A row marked created but missing the identity reads as the user's
    /// folder, which dux never deletes.
    #[test]
    fn a_created_row_without_its_identity_reads_as_the_users_folder() {
        let (dir, store) = temp_store();
        store
            .upsert_session(&created_folder_session("sa1", "/x/agents/otter"))
            .unwrap();
        drop(store);
        let conn = Connection::open(dir.path().join("sessions.sqlite3")).unwrap();
        conn.execute(
            "update agent_sessions set folder_inode = null where id = 'sa1'",
            [],
        )
        .unwrap();
        drop(conn);
        let reopened = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        let loaded = reopened.load_sessions().unwrap();
        assert!(!loaded[0].workspace.folder_created_by_dux());
        assert_eq!(loaded[0].folder_path(), Some("/x/agents/otter"));
    }

    /// A `created` row with its numbers but no mark still reads as a folder
    /// dux created, with no mark, which keeps the folder when the agent is
    /// deleted.
    #[test]
    fn a_created_row_without_a_mark_reads_with_no_mark() {
        let (dir, store) = temp_store();
        store
            .upsert_session(&created_folder_session("sa1", "/x/agents/otter"))
            .unwrap();
        drop(store);
        let conn = Connection::open(dir.path().join("sessions.sqlite3")).unwrap();
        conn.execute(
            "update agent_sessions set folder_mark = null where id = 'sa1'",
            [],
        )
        .unwrap();
        drop(conn);
        let reopened = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        let loaded = reopened.load_sessions().unwrap();
        match loaded[0].workspace.folder_removal_right() {
            crate::model::FolderRemovalRight::CreatedByDux { identity, .. } => {
                assert_eq!(identity.mark, None);
            }
            other => panic!("expected a folder dux created, got {other:?}"),
        }
    }

    /// The git COLUMNS of a standalone row are empty on disk, read straight from
    /// the database rather than through the accessors.
    ///
    /// The accessors answer `None` for a folder workspace unconditionally, so
    /// asserting through them would pass even if the writer had put a real
    /// branch name in the row. This reads the raw values, because "the row holds
    /// no branch identity" is the claim.
    #[test]
    fn a_standalone_rows_git_columns_are_empty_on_disk() {
        let (dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        drop(store);

        let conn = Connection::open(dir.path().join("sessions.sqlite3")).unwrap();
        let (kind, project_id, branch, initial, source, worktree, folder): (
            String,
            String,
            String,
            Option<String>,
            String,
            String,
            Option<String>,
        ) = conn
            .query_row(
                "select workspace_kind, project_id, branch_name, initial_branch, \
                 source_branch, worktree_path, folder_path from agent_sessions where id = 'sa1'",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(kind, "folder");
        assert_eq!(folder.as_deref(), Some("/home/someone/notes"));
        assert_eq!(project_id, "");
        assert_eq!(branch, "");
        assert_eq!(initial.unwrap_or_default(), "");
        assert_eq!(source, "");
        assert_eq!(worktree, "");
    }

    /// A folder row that names no folder is not an agent dux can load, so it is
    /// skipped rather than admitted with a directory of "" that a PTY would be
    /// spawned in. Only reachable from a row a newer dux or a person wrote.
    #[test]
    fn a_folder_row_with_no_folder_is_refused_rather_than_loaded_empty() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        store
            .conn
            .execute(
                "update agent_sessions set folder_path = null where id = 'sa1'",
                [],
            )
            .unwrap();

        let loaded = store.load_sessions().unwrap();
        assert!(
            loaded.iter().all(|s| s.id != "sa1"),
            "a row with no directory to run in must not load as an agent"
        );

        // An empty string is the same fact spelled differently.
        store
            .conn
            .execute(
                "update agent_sessions set folder_path = '' where id = 'sa1'",
                [],
            )
            .unwrap();
        assert!(store.load_sessions().unwrap().iter().all(|s| s.id != "sa1"));
    }

    /// The same strictness from the other side: a MANAGED row that names no
    /// worktree is skipped too.
    ///
    /// It is reachable the same way the folder arm's refusal is, and by one more
    /// door: an unknown `workspace_kind` reads as managed on purpose, so a row
    /// whose real shape this build has never heard of arrives here with every
    /// git column empty. Loaded, it would enrol in branch sync with an empty
    /// branch and render as a nameless row pointing at "".
    #[test]
    fn a_managed_row_with_no_worktree_is_refused_rather_than_loaded_empty() {
        let (_dir, store) = temp_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("m1", "p1", now, now))
            .unwrap();
        store
            .conn
            .execute(
                "update agent_sessions set worktree_path = '' where id = 'm1'",
                [],
            )
            .unwrap();
        assert!(
            store.load_sessions().unwrap().iter().all(|s| s.id != "m1"),
            "a managed row with no worktree must not load as an agent"
        );

        // And through the other door: a kind this build cannot classify reads as
        // managed, and such a row has no worktree either.
        store
            .conn
            .execute(
                "update agent_sessions set workspace_kind = 'something-newer' where id = 'm1'",
                [],
            )
            .unwrap();
        assert!(store.load_sessions().unwrap().iter().all(|s| s.id != "m1"));
    }

    fn external_session(id: &str, project_id: &str, worktree: &str) -> AgentSession {
        let mut session = standalone_session(id, worktree);
        session.workspace = AgentWorkspace::External(crate::model::ExternalWorkspace {
            project_id: project_id.to_string(),
            project_path: Some("/repo".to_string()),
            source_branch: "main".to_string(),
            branch_name: "mine".to_string(),
            initial_branch: "mine".to_string(),
            worktree_path: worktree.to_string(),
        });
        session
    }

    /// The raw columns of one agent's row, as a build that reads them without
    /// this binary's accessors sees them.
    fn raw_workspace_columns(store: &SessionStore, id: &str) -> [String; 6] {
        store
            .conn
            .query_row(
                "select workspace_kind, project_id, worktree_path, coalesce(folder_path, ''),                  folder_origin, branch_provenance from agent_sessions where id = ?1",
                params![id],
                |row| {
                    Ok([
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ])
                },
            )
            .unwrap()
    }

    /// An agent in the person's own worktree comes back from the database as
    /// the same workspace, through the insert and the update, and its row keeps
    /// the worktree's path out of the column a managed removal reads.
    #[test]
    fn an_external_worktree_row_round_trips_and_names_no_managed_worktree() {
        let (dir, store) = temp_store();
        let mut session = external_session("x1", "p1", "/home/someone/repo-mine");
        store.upsert_session(&session).unwrap();
        session.workspace.set_branch_name("moved-on");
        store.upsert_session(&session).unwrap();
        drop(store);

        let reopened = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        let loaded = reopened.load_sessions().unwrap();
        let loaded = loaded.iter().find(|s| s.id == "x1").expect("row");
        assert_eq!(loaded.workspace, session.workspace);
        assert_eq!(
            raw_workspace_columns(&reopened, "x1"),
            [
                "external",
                "p1",
                "",
                "/home/someone/repo-mine",
                "chosen",
                "adopted"
            ]
            .map(str::to_string)
        );
    }

    /// The path is the whole identity of the directory the agent runs in, so a
    /// row without one is not loaded.
    #[test]
    fn an_external_worktree_row_with_no_folder_is_refused_rather_than_loaded_empty() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&external_session("x1", "p1", "/home/someone/repo-mine"))
            .unwrap();
        for empty in ["null", "''", "'   '"] {
            store.run_sql_for_tests(&format!(
                "update agent_sessions set folder_path = {empty} where id = 'x1'"
            ));
            assert!(
                store.load_sessions().unwrap().iter().all(|s| s.id != "x1"),
                "folder_path = {empty} must not load as an agent"
            );
        }
    }

    /// A build that does not know the external kind reads it through the
    /// unknown-kind door, as a managed row. Such a row names no worktree, so
    /// that build skips it instead of taking the person's worktree for one it
    /// may remove.
    #[test]
    fn an_external_worktree_row_read_as_an_unknown_kind_is_skipped() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&external_session("x1", "p1", "/home/someone/repo-mine"))
            .unwrap();
        store.run_sql_for_tests(
            "update agent_sessions set workspace_kind = 'something-newer' where id = 'x1'",
        );
        assert!(store.load_sessions().unwrap().iter().all(|s| s.id != "x1"));
    }

    /// Removing the project removes an external agent's records with it,
    /// in every table that names a session; the worktree is not the store's.
    #[test]
    fn removing_a_project_removes_its_external_agents_records() {
        let (_dir, store) = temp_store();
        store
            .upsert_project(&sample_project_row("p1", "/tmp/p1"))
            .unwrap();
        store
            .upsert_session(&external_session("x1", "p1", "/home/someone/repo-mine"))
            .unwrap();
        seed_every_session_table(&store, "x1");

        let removed = store.remove_project_records("p1").unwrap();

        assert_eq!(removed, vec!["x1".to_string()]);
        // A pending removal outlives its agent's record by design, and is only
        // ever written for a directory dux created.
        for table in tables_with_a_session_id(&store)
            .into_iter()
            .filter(|table| {
                table != "pending_folder_removals" && table != "pending_worktree_removals"
            })
        {
            assert_eq!(rows_for(&store, &table, "x1"), 0, "{table}");
        }
        assert!(store.load_sessions().unwrap().is_empty());
    }

    /// A new standalone agent lands at the TOP of the list.
    ///
    /// Its row stores an empty project id, so taking the minimum over "its
    /// project" would only place it above the other standalone agents, which in
    /// a flat, globally ordered list means somewhere in the middle.
    #[test]
    fn a_new_standalone_agent_lands_above_every_other_agent() {
        let (_dir, store) = temp_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("a", "p1", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("b", "p2", now, now))
            .unwrap();
        let top_before = store.min_session_sort_order_overall().unwrap().unwrap();

        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        let placed: i64 = store
            .conn
            .query_row(
                "select sort_order from agent_sessions where id = 'sa1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            placed < top_before,
            "a new standalone agent goes above every other agent, got {placed} against {top_before}"
        );
    }

    /// A new managed agent lands at the top of the one global list too, never
    /// merely the top of its own project, which would share a position with
    /// another project's agent.
    #[test]
    fn a_new_managed_agent_lands_above_every_other_agent() {
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("a", "p1", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("b", "p2", now, now))
            .unwrap();
        store
            .set_global_session_order(&["b".into(), "a".into()])
            .unwrap();

        store
            .upsert_session(&test_session_in("c", "p1", now, now))
            .unwrap();

        let positions: Vec<(String, i64)> = store
            .conn
            .prepare("select id, sort_order from agent_sessions order by sort_order")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            positions,
            vec![
                ("c".to_string(), -1),
                ("b".to_string(), 0),
                ("a".to_string(), 1)
            ]
        );
    }

    #[test]
    fn an_update_of_a_standalone_row_keeps_it_a_folder() {
        let (_dir, store) = temp_store();
        let mut session = standalone_session("sa1", "/home/someone/notes");
        store.upsert_session(&session).unwrap();
        session.title = Some("renamed".to_string());
        store.upsert_session(&session).unwrap();

        let loaded = store.load_sessions().unwrap();
        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert_eq!(session.title.as_deref(), Some("renamed"));
        assert_eq!(session.folder_path(), Some("/home/someone/notes"));
        assert_eq!(session.branch_name(), None);
    }

    /// The self-healing backfill freezes an empty `initial_branch` to
    /// `branch_name`. What this pins is the OUTCOME for a standalone row: it
    /// comes back through `migrate()` with no branch identity invented for it.
    ///
    /// It deliberately does not claim to prove the kind gate is load-bearing,
    /// because it is not: a folder row has `branch_name` empty too, so the
    /// assignment would be '' to '' with or without the gate. The gate is there
    /// so a future change to either side (a default branch name, a non-empty
    /// placeholder) cannot start writing a branch onto an agent that has none,
    /// and this test is what would notice if one did.
    #[test]
    fn the_initial_branch_healing_never_touches_a_standalone_row() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        store.migrate().unwrap();

        let loaded = store.load_sessions().unwrap();
        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert_eq!(session.branch_name(), None);
        assert_eq!(session.initial_branch(), None);
    }

    /// The one-time title freeze writes `title = branch_name` for NULL titles,
    /// and it must skip a folder row: freezing an empty branch name into a title
    /// would leave the row with no label at all.
    ///
    /// Built on a store where the freeze REALLY RUNS. The arm is gated on
    /// `initial_branch` being added by this very migration, which `temp_store`
    /// (already migrated) never triggers, so a test written against that fixture
    /// would pass with the gate deleted. Here the table is created with the kind
    /// and folder columns but WITHOUT `initial_branch`, so migrating adds it and
    /// the one-time freeze fires with a standalone row present.
    #[test]
    fn the_title_freeze_never_gives_a_standalone_row_an_empty_name() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r"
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
                updated_at text not null,
                workspace_kind text not null default 'managed',
                folder_path text
            );
            ",
        )
        .unwrap();
        // A folder row and a managed row side by side, both with a NULL title.
        conn.execute(
            "insert into agent_sessions (id, project_id, provider, source_branch, \
             branch_name, worktree_path, title, project_path, status, created_at, \
             updated_at, workspace_kind, folder_path) values \
             ('sa1', '', 'claude', '', '', '', null, null, 'detached', '2026-01-01T00:00:00Z', \
             '2026-01-01T00:00:00Z', 'folder', '/home/someone/notes')",
            [],
        )
        .unwrap();
        conn.execute(
            "insert into agent_sessions (id, project_id, provider, source_branch, \
             branch_name, worktree_path, title, project_path, status, created_at, \
             updated_at, workspace_kind, folder_path) values \
             ('s1', 'p1', 'claude', 'main', 'feat', '/tmp/wt', null, null, 'detached', \
             '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 'managed', null)",
            [],
        )
        .unwrap();
        let store = SessionStore::with_connection(conn);
        store.migrate().unwrap();

        // Proof the freeze really ran in this fixture: the managed row's NULL
        // title was frozen to its branch name. Without this the assertions below
        // would hold for a migration that did nothing at all.
        let loaded = store.load_sessions().unwrap();
        let managed = loaded.iter().find(|s| s.id == "s1").expect("managed row");
        assert_eq!(managed.title.as_deref(), Some("feat"));

        let session = loaded.iter().find(|s| s.id == "sa1").expect("row");
        assert_eq!(
            session.title, None,
            "a frozen empty branch name would leave the row with no label at all"
        );
        assert_ne!(session.display_label(), "");
    }

    /// A standalone row stores empty text under `project_id` (the column is NOT
    /// NULL). `remove_project_records` scopes by a project-id subquery, so an
    /// empty id can never match a real project's cascade. Pinned anyway,
    /// because this is the difference between removing one project and
    /// mass-deleting every standalone agent the user has.
    #[test]
    fn removing_a_project_never_cascades_into_standalone_agents() {
        let (_dir, store) = temp_store();
        store
            .upsert_project(&sample_project_row("p1", "/tmp/p1"))
            .unwrap();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();

        store.remove_project_records("p1").unwrap();

        let loaded = store.load_sessions().unwrap();
        assert!(
            loaded.iter().any(|s| s.id == "sa1"),
            "a standalone agent belongs to no project and must survive every project removal"
        );
    }

    /// And the pathological spelling of the same thing: a project whose id is
    /// literally the empty string must not sweep up the standalone rows whose
    /// stored project id is also empty.
    #[test]
    fn even_a_project_with_an_empty_id_cannot_cascade_into_standalone_agents() {
        let (_dir, store) = temp_store();
        store
            .upsert_session(&standalone_session("sa1", "/home/someone/notes"))
            .unwrap();
        store.set_minted_branch_rename("sa1", "kept").unwrap();
        seed_every_session_table(&store, "sa1");

        let tables = tables_with_a_session_id(&store);
        let before: Vec<i64> = tables
            .iter()
            .map(|table| rows_for(&store, table, "sa1"))
            .collect();
        for (table, rows) in tables.iter().zip(&before) {
            assert!(
                *rows > 0,
                "{table} has a session_id column but `seed_every_session_table` gives it no row"
            );
        }

        store.remove_project_records("").unwrap();

        for (table, rows) in tables.iter().zip(&before) {
            assert_eq!(rows_for(&store, table, "sa1"), *rows, "{table}");
        }

        let loaded = store.load_sessions().unwrap();
        assert!(
            loaded.iter().any(|s| s.id == "sa1"),
            "the kind column, not the project id, is what says who owns a row"
        );
        assert_eq!(
            store.load_minted_branch_renames().unwrap(),
            vec![("sa1".to_string(), "kept".to_string())]
        );
    }

    /// The database mirrors the same per-project `env` map that made
    /// `config.toml` `0600`, and SQLite's `-wal`/`-shm` sidecars carry the same
    /// content.
    ///
    /// On a FIRST open the sidecars do not yet exist when the tightening loop
    /// runs, so the loop cannot be what makes them owner-only: SQLite creates
    /// them afterwards and they INHERIT the database file's mode. The loop
    /// entries are load-bearing in the reopen test below, not here. Every
    /// metadata read is unwrapped: a sidecar that is not there must fail the
    /// test, not pass silently.
    #[test]
    fn sidecars_created_after_the_open_inherit_the_databases_owner_only_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.sqlite3");
        let store = SessionStore::open(&db).unwrap();
        // Force a WAL write so the sidecars definitely exist.
        store
            .conn
            .execute_batch("create table if not exists probe (x);")
            .unwrap();

        for path in [
            db.clone(),
            sidecar_path(&db, "-wal"),
            sidecar_path(&db, "-shm"),
        ] {
            let meta = std::fs::metadata(&path)
                .unwrap_or_else(|e| panic!("{} must exist to be checked: {e}", path.display()));
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(
                mode & 0o077,
                0,
                "{} should not be group/world readable, got {mode:o}",
                path.display()
            );
        }
    }

    /// This is what the `-wal`/`-shm` entries in the tightening loop are FOR: a
    /// sidecar that already exists at a loose mode when dux opens the database,
    /// as an older installation would have left it. The sidecars only exist
    /// while a connection is open (SQLite removes them when the last one
    /// closes), so the first store is held open across the second open.
    #[test]
    fn open_tightens_sidecars_left_world_readable_by_an_older_install() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.sqlite3");
        let holder = SessionStore::open(&db).unwrap();
        holder
            .conn
            .execute_batch("create table if not exists probe (x);")
            .unwrap();

        let wal = sidecar_path(&db, "-wal");
        let shm = sidecar_path(&db, "-shm");
        for path in [&wal, &shm] {
            assert!(path.exists(), "{} must exist for this test", path.display());
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        let _second = SessionStore::open(&db).unwrap();

        for path in [&wal, &shm] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o600,
                "{} should have been tightened on open, got {mode:o}",
                path.display()
            );
        }
    }

    #[test]
    fn open_tightens_a_database_left_world_readable_by_an_older_install() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.sqlite3");
        drop(SessionStore::open(&db).unwrap());
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();

        let _store = SessionStore::open(&db).unwrap();
        let mode = std::fs::metadata(&db).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");
    }

    #[test]
    fn agent_tabs_table_is_idempotent_and_empty_on_fresh_db() {
        let store = test_store();
        // migrate() ran in open(); a second migrate is a no-op.
        store.migrate().unwrap();
        assert!(store.load_agent_tabs().unwrap().is_empty());
    }

    #[test]
    fn agent_tab_crud_round_trips() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.insert_agent_tab(&test_tab("t1", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 2)).unwrap();

        let loaded = store.load_agent_tabs().unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].id, "t1");
        assert_eq!(loaded[0].provider.as_str(), "codex");
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 2);
        assert_eq!(store.max_tab_sort_order("s1").unwrap(), Some(2));
        assert_eq!(store.max_tab_sort_order("nope").unwrap(), None);

        store.update_agent_tab_provider("t1", "claude").unwrap();
        assert_eq!(
            store.load_agent_tabs().unwrap()[0].provider.as_str(),
            "claude"
        );

        store.delete_agent_tab("t1").unwrap();
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 1);
    }

    #[test]
    fn delete_session_removes_its_agent_tabs_rows() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.upsert_session(&test_session("s2", now, now)).unwrap();
        store.insert_agent_tab(&test_tab("t1", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s2", 1)).unwrap();

        store.delete_session("s1").unwrap();
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 0);
        assert_eq!(store.count_agent_tabs("s2").unwrap(), 1);
    }

    #[test]
    fn remove_project_records_removes_all_its_sessions_tabs() {
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("s1", "projA", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("s2", "projB", now, now))
            .unwrap();
        store.insert_agent_tab(&test_tab("t1", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s2", 1)).unwrap();

        store.remove_project_records("projA").unwrap();
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 0);
        assert_eq!(store.count_agent_tabs("s2").unwrap(), 1);
    }

    #[test]
    fn migrate_sweeps_orphan_tabs_with_no_session() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t1", "s1", 1)).unwrap();
        // A row whose session was removed by an older binary that didn't cascade.
        store
            .insert_agent_tab(&test_tab("orphan", "gone", 1))
            .unwrap();

        store.migrate().unwrap();

        let loaded: Vec<String> = store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(loaded, vec!["slot-1".to_string(), "t1".to_string()]);
    }

    /// A binary older than the minted-rename table deletes a session with
    /// foreign keys off: the session goes and its rename row stays. The next
    /// open of a binary that knows the table sweeps it, so a later session
    /// reusing the id cannot inherit an age guard that was never its own.
    #[test]
    fn reopening_after_a_downgrade_sweeps_minted_renames_with_no_session() {
        let (dir, store) = temp_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.upsert_session(&test_session("s2", now, now)).unwrap();
        store.set_minted_branch_rename("s1", "gone").unwrap();
        store.set_minted_branch_rename("s2", "kept").unwrap();
        store
            .conn
            .execute_batch(
                "pragma foreign_keys = off; delete from agent_sessions where id = 's1'; \
                 pragma foreign_keys = on;",
            )
            .unwrap();
        drop(store);

        let reopened = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();

        assert_eq!(
            reopened.load_minted_branch_renames().unwrap(),
            vec![("s2".to_string(), "kept".to_string())]
        );
    }

    #[test]
    fn load_agent_tabs_is_a_plain_reader_and_sweeps_nothing() {
        let store = test_store();
        store
            .insert_agent_tab(&test_tab("orphan", "gone", 1))
            .unwrap();

        let loaded = store.load_agent_tabs().unwrap();

        assert_eq!(
            loaded.len(),
            1,
            "the sweep belongs to migrate(), so a read must not delete rows"
        );
    }

    /// A session row shaped the way this branch's dev databases are: a real
    /// session with no `slot_tab_id` pointer and no first-tab row, because the
    /// slot tab was synthesized from the session record rather than stored.
    fn pre_pivot_session(store: &SessionStore, id: &str, provider: &str) {
        let now = Utc::now();
        let mut session = test_session(id, now, now);
        session.provider = crate::model::ProviderKind::new(provider);
        store.upsert_session(&session).unwrap();
        store
            .conn
            .execute(
                "update agent_sessions set slot_tab_id = null where id = ?1",
                params![id],
            )
            .unwrap();
    }

    fn slot_pointer(store: &SessionStore, id: &str) -> Option<String> {
        store
            .conn
            .query_row(
                "select slot_tab_id from agent_sessions where id = ?1",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .unwrap()
    }

    #[test]
    fn create_session_writes_the_session_its_slot_tab_row_and_the_pointer_at_once() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        session.provider = crate::model::ProviderKind::new("codex");
        store.create_session(&session).unwrap();

        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].slot_tab_id, "slot-1");
        let tabs = store.load_agent_tabs().unwrap();
        assert_eq!(tabs.len(), 1, "the first tab is a row like any other");
        assert_eq!(tabs[0].id, "slot-1");
        assert_eq!(tabs[0].session_id, "s1");
        assert_eq!(tabs[0].provider.as_str(), "codex");
    }

    #[test]
    fn create_session_writes_nothing_at_all_when_the_slot_tab_row_cannot_be_written() {
        let store = test_store();
        let now = Utc::now();
        // Somebody else already holds this tab id, so the slot row's INSERT
        // fails. The session row must not survive on its own: a session with no
        // slot tab is exactly the half-created state the transaction exists to
        // prevent.
        store
            .upsert_session(&test_session("other", now, now))
            .unwrap();
        store
            .insert_agent_tab(&test_tab("slot-1", "other", 1))
            .unwrap();

        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        assert!(store.create_session(&session).is_err());
        assert!(
            store.load_sessions().unwrap().iter().all(|s| s.id != "s1"),
            "the session row must roll back with the slot tab row"
        );
    }

    #[test]
    fn create_session_places_the_slot_row_before_every_tab_added_later() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        let next = store.max_tab_sort_order("s1").unwrap().unwrap_or(0) + 1;
        store.insert_agent_tab(&test_tab("t2", "s1", next)).unwrap();

        let ids: Vec<String> = store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec!["slot-1".to_string(), "t2".to_string()]);
    }

    #[test]
    fn migration_mints_a_slot_tab_row_for_a_session_that_predates_the_pointer() {
        let store = test_store();
        pre_pivot_session(&store, "s1", "codex");
        assert_eq!(slot_pointer(&store, "s1"), None);

        store.migrate().unwrap();

        let pointer = slot_pointer(&store, "s1").expect("the migration sets the pointer");
        assert_ne!(
            pointer, "s1",
            "the slot tab gets a generated id, not the session id"
        );
        let tabs = store.load_agent_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, pointer);
        assert_eq!(
            tabs[0].provider.as_str(),
            "codex",
            "the minted row carries the provider the session was running"
        );
    }

    #[test]
    fn migration_keeps_every_existing_extra_tab_after_the_minted_first_row() {
        let store = test_store();
        pre_pivot_session(&store, "s1", "claude");
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();

        store.migrate().unwrap();

        let pointer = slot_pointer(&store, "s1").unwrap();
        let ids: Vec<String> = store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![pointer, "t2".to_string(), "t3".to_string()]);
    }

    fn positions(store: &SessionStore, session: &str) -> Vec<(String, i64)> {
        let mut tabs: Vec<_> = store
            .load_agent_tabs()
            .unwrap()
            .into_iter()
            .filter(|t| t.session_id == session)
            .map(|t| (t.id, t.sort_order))
            .collect();
        tabs.sort_by_key(|(_, position)| *position);
        tabs
    }

    #[test]
    fn position_migration_renumbers_each_strip_in_the_order_it_showed_before() {
        let store = test_store();
        let now = Utc::now();
        // A strip whose slot row kept a high stamp after a past promotion, and
        // whose extras carry gaps: the slot tab still showed first.
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store
            .conn
            .execute(
                "update agent_tabs set sort_order = 9 where id = 'slot-1'",
                [],
            )
            .unwrap();
        store.insert_agent_tab(&test_tab("t3", "s1", 7)).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 2)).unwrap();
        let mut other = test_session("s2", now, now);
        other.slot_tab_id = "slot-2".to_string();
        store.create_session(&other).unwrap();
        store.insert_agent_tab(&test_tab("u2", "s2", 1)).unwrap();
        store
            .conn
            .execute(
                "delete from app_state where key = ?1",
                params![TAB_POSITIONS_KEY],
            )
            .unwrap();

        store.migrate().unwrap();

        assert_eq!(
            positions(&store, "s1"),
            vec![
                ("slot-1".to_string(), 0),
                ("t2".to_string(), 1),
                ("t3".to_string(), 2)
            ]
        );
        assert_eq!(
            positions(&store, "s2"),
            vec![("slot-2".to_string(), 0), ("u2".to_string(), 1)]
        );
    }

    #[test]
    fn position_migration_runs_once_so_a_hand_placed_slot_tab_stays_put() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        store
            .set_tab_positions("s1", &["t2".to_string(), "slot-1".to_string()])
            .unwrap();

        store.migrate().unwrap();

        assert_eq!(
            positions(&store, "s1"),
            vec![("t2".to_string(), 0), ("slot-1".to_string(), 1)]
        );
    }

    #[test]
    fn set_tab_positions_writes_every_position_or_none() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        let mut other = test_session("s2", now, now);
        other.slot_tab_id = "slot-2".to_string();
        store.create_session(&other).unwrap();

        let err = store.set_tab_positions(
            "s1",
            &["t2".to_string(), "slot-1".to_string(), "slot-2".to_string()],
        );

        assert!(err.is_err(), "another agent's tab cannot be placed");
        assert_eq!(
            positions(&store, "s1"),
            vec![("slot-1".to_string(), 0), ("t2".to_string(), 1)],
            "the failed write rolled the earlier positions back"
        );
    }

    #[test]
    fn migration_is_a_no_op_on_a_second_run() {
        let store = test_store();
        pre_pivot_session(&store, "s1", "claude");
        store.migrate().unwrap();
        let pointer = slot_pointer(&store, "s1").unwrap();
        let before = store.load_agent_tabs().unwrap();

        store.migrate().unwrap();

        assert_eq!(slot_pointer(&store, "s1").unwrap(), pointer);
        let after = store.load_agent_tabs().unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after[0].id, before[0].id);
    }

    #[test]
    fn a_failed_slot_tab_migration_aborts_the_open_rather_than_half_migrating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        {
            let store = SessionStore::open(&path).unwrap();
            pre_pivot_session(&store, "s1", "claude");
            // A corrupted `agent_tabs` the minting INSERT cannot satisfy. The
            // table already exists, so `create table if not exists` leaves it
            // alone and the migration's INSERT is the thing that fails.
            store
                .conn
                .execute_batch(
                    "drop table agent_tabs; \
                     create table agent_tabs ( \
                        id text primary key, \
                        session_id text not null, \
                        provider text not null, \
                        sort_order integer not null default 0, \
                        created_at text not null, \
                        unsatisfiable text not null \
                     );",
                )
                .unwrap();
        }

        let Err(err) = SessionStore::open(&path) else {
            panic!("a failed migration must stop startup")
        };
        assert!(
            format!("{err:#}").contains("slot tab"),
            "the failure must name what could not be migrated, got: {err:#}"
        );
        let conn = Connection::open(&path).unwrap();
        let pointer: Option<String> = conn
            .query_row(
                "select slot_tab_id from agent_sessions where id = 's1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pointer, None, "a failed migration leaves nothing behind");
    }

    /// A worker's connection to the live database repairs nothing: the state
    /// a start-up repair would act on is left for the code that owns it.
    #[test]
    fn a_live_open_runs_no_start_up_repair() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        let store = SessionStore::open(&path).unwrap();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        store.delete_agent_tab("slot-1").unwrap();

        drop(SessionStore::open_live(&path).unwrap());

        assert_eq!(slot_pointer(&store, "s1").as_deref(), Some("slot-1"));
        assert_eq!(
            store.count_agent_tabs("s1").unwrap(),
            1,
            "the extra tab stays an extra"
        );
    }

    #[test]
    fn migrate_heals_a_pointer_that_names_no_row_by_adopting_the_oldest_tab() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        session.provider = crate::model::ProviderKind::new("claude");
        store.create_session(&session).unwrap();
        // `test_tab` builds codex tabs, so the adopted tab's provider differs
        // from the vanished slot tab's.
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();
        // The slot row vanished without the pointer moving with it.
        store.delete_agent_tab("slot-1").unwrap();

        store.migrate().unwrap();

        assert_eq!(
            slot_pointer(&store, "s1").as_deref(),
            Some("t2"),
            "the oldest surviving tab takes the slot"
        );
        assert_eq!(
            store.load_sessions().unwrap()[0].provider.as_str(),
            "codex",
            "the session's provider mirror must follow the slot it now points at"
        );
    }

    #[test]
    fn migrate_treats_a_blank_pointer_the_same_as_a_missing_one_and_mints() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        // A hand-edited row, or one written by a build that spelled "no pointer
        // yet" as the empty string.
        store
            .conn
            .execute(
                "update agent_sessions set slot_tab_id = '' where id = 's1'",
                [],
            )
            .unwrap();

        store.migrate().unwrap();

        let pointer = slot_pointer(&store, "s1").expect("healed");
        assert!(
            pointer != "t2" && pointer != "slot-1",
            "a blank pointer means unmigrated, so a fresh first tab is minted \
             rather than tab 2 being adopted, got {pointer}"
        );
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 3);
    }

    #[test]
    fn migrate_treats_a_pointer_at_another_sessions_tab_as_dangling() {
        let store = test_store();
        let now = Utc::now();
        let mut first = test_session("s1", now, now);
        first.slot_tab_id = "slot-1".to_string();
        store.create_session(&first).unwrap();
        let mut second = test_session("s2", now, now);
        second.slot_tab_id = "slot-2".to_string();
        store.create_session(&second).unwrap();
        // s1's slot now names a tab that lives in s2's strip.
        store
            .conn
            .execute(
                "update agent_sessions set slot_tab_id = 'slot-2' where id = 's1'",
                [],
            )
            .unwrap();

        store.migrate().unwrap();

        assert_eq!(
            slot_pointer(&store, "s1").as_deref(),
            Some("slot-1"),
            "a pointer into another agent's tabs is dangling, so s1 adopts its \
             own oldest tab"
        );
        assert_eq!(
            slot_pointer(&store, "s2").as_deref(),
            Some("slot-2"),
            "the other agent is untouched"
        );
    }

    #[test]
    fn upserting_a_pre_pivot_session_still_leaves_its_first_tab_to_be_minted() {
        let store = test_store();
        pre_pivot_session(&store, "s1", "claude");
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();
        store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();

        // The commonest write there is: load the agent, then re-upsert it on a
        // status change. The loaded record carries the read path's stand-in
        // pointer; storing it would turn "not migrated" into "dangling".
        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        store.upsert_session(&loaded[0]).unwrap();

        store.migrate().unwrap();

        assert_eq!(
            store.count_agent_tabs("s1").unwrap(),
            3,
            "the agent's first tab must be minted, leaving its three tabs intact"
        );
        let pointer = slot_pointer(&store, "s1").expect("migrated");
        assert!(
            pointer != "t2" && pointer != "t3" && pointer != "s1",
            "the minted tab takes the slot, not an existing tab, got {pointer}"
        );
    }

    #[test]
    fn migrate_heals_a_dangling_pointer_with_no_tabs_left_by_minting_one() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        session.provider = crate::model::ProviderKind::new("codex");
        store.create_session(&session).unwrap();
        store.delete_agent_tab("slot-1").unwrap();

        store.migrate().unwrap();

        let pointer = slot_pointer(&store, "s1").expect("healed");
        assert_ne!(pointer, "slot-1");
        let tabs = store.load_agent_tabs().unwrap();
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, pointer);
        assert_eq!(tabs[0].provider.as_str(), "codex");
    }

    /// Two connections opening the same database on the first boot after an
    /// upgrade: the second holds the write lock having already given `s1` its
    /// first tab, and commits only after the first had time to look. The one
    /// that waited must see what the other wrote rather than mint a second
    /// first tab.
    #[test]
    fn a_slot_tab_backfill_waiting_on_another_connection_mints_nothing_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        let store = SessionStore::open(&path).unwrap();
        pre_pivot_session(&store, "s1", "claude");
        let other = Connection::open(&path).unwrap();
        let tx = immediate_tx(&other).unwrap();
        tx.execute(
            "insert into agent_tabs (id, session_id, provider, sort_order, created_at) \
             values ('other-tab', 's1', 'claude', 0, '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        tx.execute(
            "update agent_sessions set slot_tab_id = 'other-tab' where id = 's1'",
            [],
        )
        .unwrap();

        let waiting = std::thread::spawn(move || {
            store.backfill_slot_tabs().unwrap();
            store
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        tx.commit().unwrap();
        let store = waiting.join().unwrap();

        let tabs: i64 = store
            .conn
            .query_row(
                "select count(*) from agent_tabs where session_id = 's1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tabs, 1);
    }

    #[test]
    fn deleting_a_session_removes_its_slot_tab_row_with_the_rest() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();

        store.delete_session("s1").unwrap();

        assert_eq!(store.count_agent_tabs("s1").unwrap(), 0);
        assert!(store.load_agent_tabs().unwrap().is_empty());
    }

    #[test]
    fn set_slot_provider_moves_the_row_and_the_session_mirror_together() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        session.provider = crate::model::ProviderKind::new("claude");
        store.create_session(&session).unwrap();

        store.set_slot_provider("s1", "codex", Utc::now()).unwrap();

        assert_eq!(store.load_sessions().unwrap()[0].provider.as_str(), "codex");
        assert_eq!(
            store.load_agent_tabs().unwrap()[0].provider.as_str(),
            "codex"
        );
    }

    /// The shape every promotion test starts from: an agent whose slot tab is
    /// `slot-1` and which has one extra tab, `t2`.
    fn session_with_one_extra_tab(store: &SessionStore) {
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        session.provider = crate::model::ProviderKind::new("claude");
        store.create_session(&session).unwrap();
        let mut extra = test_tab("t2", "s1", 1);
        extra.provider = crate::model::ProviderKind::new("codex");
        store.insert_agent_tab(&extra).unwrap();
    }

    #[test]
    fn promote_tab_to_slot_moves_the_pointer_the_mirror_and_the_old_row_at_once() {
        let store = test_store();
        session_with_one_extra_tab(&store);

        store
            .promote_tab_to_slot("s1", "t2", "slot-1", "codex", Utc::now())
            .unwrap();

        let session = store.load_sessions().unwrap().remove(0);
        assert_eq!(session.slot_tab_id, "t2", "the pointer names the successor");
        assert_eq!(
            session.provider.as_str(),
            "codex",
            "the session's provider mirrors the promoted tab's"
        );
        let tabs = store.load_agent_tabs().unwrap();
        assert_eq!(
            tabs.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec!["t2"],
            "the closed slot tab's row is gone and the promoted row survives"
        );
    }

    #[test]
    fn promote_tab_to_slot_restores_the_same_shape_on_reload() {
        // The invariant a restart depends on: after a promotion the store reads
        // back with the promoted tab in the slot and NOT among the extras, and
        // the cap counts each surviving tab exactly once.
        let store = test_store();
        session_with_one_extra_tab(&store);
        store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();

        store
            .promote_tab_to_slot("s1", "t2", "slot-1", "codex", Utc::now())
            .unwrap();

        assert_eq!(store.load_sessions().unwrap()[0].slot_tab_id, "t2");
        let extras: Vec<String> = store
            .load_extra_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(
            extras,
            vec!["t3".to_string()],
            "the promoted tab is the slot, so it is not an extra as well"
        );
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 2);
    }

    #[test]
    fn promote_tab_to_slot_forgets_a_focus_memory_the_promotion_invalidated() {
        // The slot tab is represented in the focus memory as absence, so a
        // memory naming the promoted tab must not survive the promotion; one
        // naming the departing tab must not survive its deletion either.
        for remembered in ["t2", "slot-1"] {
            let store = test_store();
            session_with_one_extra_tab(&store);
            store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();
            store.set_last_focused_tab("s1", Some(remembered)).unwrap();

            store
                .promote_tab_to_slot("s1", "t2", "slot-1", "codex", Utc::now())
                .unwrap();

            assert_eq!(
                store.load_sessions().unwrap()[0].last_focused_tab,
                None,
                "a memory of {remembered} cannot outlive this promotion"
            );
        }

        // A memory of an untouched sibling is left exactly as it was.
        let store = test_store();
        session_with_one_extra_tab(&store);
        store.insert_agent_tab(&test_tab("t3", "s1", 2)).unwrap();
        store.set_last_focused_tab("s1", Some("t3")).unwrap();
        store
            .promote_tab_to_slot("s1", "t2", "slot-1", "codex", Utc::now())
            .unwrap();
        assert_eq!(
            store.load_sessions().unwrap()[0].last_focused_tab,
            Some("t3".to_string())
        );
    }

    #[test]
    fn promote_tab_to_slot_refuses_a_tab_belonging_to_another_agent() {
        let store = test_store();
        session_with_one_extra_tab(&store);
        let now = Utc::now();
        let mut other = test_session("s2", now, now);
        other.slot_tab_id = "s2-slot".to_string();
        store.create_session(&other).unwrap();
        store
            .insert_agent_tab(&test_tab("foreign", "s2", 1))
            .unwrap();

        let err = store
            .promote_tab_to_slot("s1", "foreign", "slot-1", "codex", Utc::now())
            .expect_err("not a tab of s1");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (
                crate::answer::Reason::Unknown,
                Some(crate::answer::Subject::Tab)
            ),
            "{err}"
        );

        let session = store.load_sessions().unwrap();
        let s1 = session.iter().find(|s| s.id == "s1").unwrap();
        assert_eq!(s1.slot_tab_id, "slot-1", "the pointer must not have moved");
        assert_eq!(s1.provider.as_str(), "claude", "nor the mirror");
        assert_eq!(
            store.count_agent_tabs("s1").unwrap(),
            2,
            "nor may the old slot row have been deleted"
        );
    }

    #[test]
    fn promote_tab_to_slot_refuses_a_tab_that_does_not_exist() {
        let store = test_store();
        session_with_one_extra_tab(&store);

        let err = store
            .promote_tab_to_slot("s1", "ghost", "slot-1", "codex", Utc::now())
            .expect_err("no such tab");
        let reasoned = crate::answer::reason_of(&err);
        assert_eq!(
            (reasoned.reason, reasoned.subject),
            (
                crate::answer::Reason::Unknown,
                Some(crate::answer::Subject::Tab)
            ),
            "{err}"
        );
        assert_eq!(store.load_sessions().unwrap()[0].slot_tab_id, "slot-1");
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 2);
    }

    #[test]
    fn promote_tab_to_slot_rolls_the_pointer_back_when_the_old_row_cannot_be_deleted() {
        // Atomicity under storage failure: the pointer move and the old row's
        // deletion are one transaction, so a failure on the second half must not
        // leave the agent pointing at a tab whose predecessor is still a row.
        // A trigger injects the failure deterministically, which is the only way
        // to fail a DELETE that would otherwise always succeed.
        let store = test_store();
        session_with_one_extra_tab(&store);
        store
            .conn
            .execute_batch(
                "create trigger refuse_tab_delete before delete on agent_tabs \
                 begin select raise(abort, 'no deletes today'); end",
            )
            .unwrap();

        assert!(
            store
                .promote_tab_to_slot("s1", "t2", "slot-1", "codex", Utc::now())
                .is_err()
        );

        let session = store.load_sessions().unwrap().remove(0);
        assert_eq!(session.slot_tab_id, "slot-1");
        assert_eq!(session.provider.as_str(), "claude");
        assert_eq!(store.count_agent_tabs("s1").unwrap(), 2);
    }

    #[test]
    fn count_agent_tabs_counts_the_slot_row_too_and_extras_omit_it() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("s1", now, now);
        session.slot_tab_id = "slot-1".to_string();
        store.create_session(&session).unwrap();
        store.insert_agent_tab(&test_tab("t2", "s1", 1)).unwrap();

        assert_eq!(store.count_agent_tabs("s1").unwrap(), 2);
        let extras: Vec<String> = store
            .load_extra_agent_tabs()
            .unwrap()
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(extras, vec!["t2".to_string()]);
    }

    #[test]
    fn last_seen_version_round_trips_through_a_real_database_file() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");

        // A brand new database has never seen a version: that is what makes the
        // very first launch show the welcome screen.
        {
            let store = SessionStore::open(&db).unwrap();
            assert_eq!(store.last_seen_version().unwrap(), None);
            store.set_last_seen_version("v0.6.0").unwrap();
            assert_eq!(
                store.last_seen_version().unwrap(),
                Some("v0.6.0".to_string())
            );
            // Setting it again replaces rather than duplicating (upsert on the key).
            store.set_last_seen_version("v0.7.0").unwrap();
            assert_eq!(
                store.last_seen_version().unwrap(),
                Some("v0.7.0".to_string())
            );
        }

        // Reopening the SAME file keeps the value: dismissing on one surface is
        // remembered by the other, and across restarts.
        {
            let store = SessionStore::open(&db).unwrap();
            assert_eq!(
                store.last_seen_version().unwrap(),
                Some("v0.7.0".to_string())
            );
        }
    }

    #[test]
    fn the_instance_id_is_kept_by_its_database_and_differs_between_databases() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let first = SessionStore::open(&db).unwrap().instance_id().unwrap();
        let reopened = SessionStore::open(&db).unwrap().instance_id().unwrap();
        assert_eq!(first, reopened, "a restart must report the same dux");
        let other = tmp.path().join("other.sqlite3");
        let elsewhere = SessionStore::open(&other).unwrap().instance_id().unwrap();
        assert_ne!(first, elsewhere, "another database is another dux");
    }

    #[test]
    fn app_state_is_a_generic_key_value_table() {
        let store = test_store();
        assert_eq!(store.app_state("nope").unwrap(), None);
        store.set_app_state("k", "v").unwrap();
        store.set_app_state("other", "w").unwrap();
        assert_eq!(store.app_state("k").unwrap(), Some("v".to_string()));
        assert_eq!(store.app_state("other").unwrap(), Some("w".to_string()));
        store.set_app_state("k", "v2").unwrap();
        assert_eq!(store.app_state("k").unwrap(), Some("v2".to_string()));
        assert_eq!(store.app_state("other").unwrap(), Some("w".to_string()));
    }

    #[test]
    fn migrate_is_idempotent_for_app_state() {
        // `migrate()` runs on every open; a second open must not fail or wipe
        // the row (there is no migration-versioning table in this project).
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        SessionStore::open(&db)
            .unwrap()
            .set_app_state("k", "v")
            .unwrap();
        let store = SessionStore::open(&db).unwrap();
        assert_eq!(store.app_state("k").unwrap(), Some("v".to_string()));
    }

    /// An agent's pull request as the sync would first record it.
    fn agent_pr(owner_repo: &str, number: u64) -> crate::model::AgentPr {
        crate::model::AgentPr::found(
            &crate::model::PrInfo {
                number,
                title: format!("PR {number}"),
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
                url: format!("https://github.com/{owner_repo}/pull/{number}"),
                ..crate::model::PrInfo::default()
            },
            Utc::now(),
        )
    }

    /// How many rows `table` holds for `session_id`.
    fn rows_for(store: &SessionStore, table: &str, session_id: &str) -> i64 {
        store
            .conn
            .query_row(
                &format!("select count(*) from {table} where session_id = ?1"),
                params![session_id],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Give `session_id` a row in every table that holds pull-request state,
    /// the one-pull-request tables an older dux wrote included.
    fn seed_every_pr_table(store: &SessionStore, session_id: &str) {
        store
            .replace_agent_prs(
                session_id,
                &[agent_pr("o/r", 7)],
                &crate::model::PrPrefs {
                    sort_mode: crate::pr_list::PrSortMode::Manual,
                    hide_created_before: None,
                },
            )
            .unwrap();
        store
            .conn
            .execute_batch(&format!(
                "insert into session_prs (session_id, pr_number, owner_repo) \
                 values ('{session_id}', 7, 'o/r'); \
                 insert into session_pr_overrides (session_id, host, owner_repo, pr_number) \
                 values ('{session_id}', 'github.com', 'o/r', 7); \
                 insert into session_pr_suppressions (session_id) values ('{session_id}'); \
                 insert into session_branch_former_names \
                 (session_id, branch_name, former_name, renamed_at) \
                 values ('{session_id}', 'now', 'before', '2026-01-01T00:00:00Z');"
            ))
            .unwrap();
    }

    /// Every table the schema gives a `session_id` column.
    fn tables_with_a_session_id(store: &SessionStore) -> Vec<String> {
        let mut stmt = store
            .conn
            .prepare(
                "select m.name from sqlite_master m, pragma_table_info(m.name) p \
                 where m.type = 'table' and p.name = 'session_id' order by m.name",
            )
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    }

    /// Give `session_id` a row in every per-session table: the pull-request
    /// tables, the changes counter, a tab, a branch history row, a pending
    /// worktree removal and a pending folder removal. The minted-branch rename
    /// is set by the caller.
    fn seed_every_session_table(store: &SessionStore, session_id: &str) {
        seed_every_pr_table(store, session_id);
        store.next_changes_rev(session_id).unwrap();
        store
            .conn
            .execute_batch(&format!(
                "insert or ignore into agent_tabs (id, session_id, provider, created_at) \
                 values ('{session_id}-tab', '{session_id}', 'claude', '2026-01-01T00:00:00Z'); \
                 insert or ignore into session_branch_history \
                 (session_id, branch_name, first_seen_at) \
                 values ('{session_id}', 'seeded', '2026-01-01T00:00:00Z'); \
                 insert or ignore into pending_worktree_removals \
                 (session_id, label, project_id, project_path, worktree_path, source_branch, \
                  branch_name, initial_branch, branch_provenance, created_at) \
                 values ('{session_id}', 'l', '', '/p', '/w', 'main', 'b', 'b', 'minted', \
                 '2026-01-01T00:00:00Z'); \
                 insert or ignore into pending_folder_removals \
                 (session_id, label, folder_path, folder_device, folder_inode, created_at) \
                 values ('{session_id}', 'l', '/f', 1, 2, '2026-01-01T00:00:00Z');"
            ))
            .unwrap();
    }

    const PR_TABLES: [&str; 6] = [
        "session_pull_requests",
        "session_pr_prefs",
        "session_branch_former_names",
        "session_prs",
        "session_pr_overrides",
        "session_pr_suppressions",
    ];

    #[test]
    fn next_changes_rev_increments_and_persists_across_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");

        // First run: the counter starts at 1 and strictly increases per session,
        // independently per session id.
        {
            let store = SessionStore::open(&db).unwrap();
            assert_eq!(store.next_changes_rev("s1").unwrap(), 1);
            assert_eq!(store.next_changes_rev("s1").unwrap(), 2);
            assert_eq!(store.next_changes_rev("s1").unwrap(), 3);
            assert_eq!(store.next_changes_rev("s2").unwrap(), 1);
        }

        // Reopen the SAME database file: the counter continues from its last
        // value rather than resetting (persisted, monotonic across restarts).
        {
            let store = SessionStore::open(&db).unwrap();
            assert_eq!(store.next_changes_rev("s1").unwrap(), 4);
            assert_eq!(store.next_changes_rev("s2").unwrap(), 2);
        }
    }

    #[test]
    fn delete_session_removes_its_changes_rev_row() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        assert_eq!(store.next_changes_rev("s1").unwrap(), 1);
        assert_eq!(store.next_changes_rev("s1").unwrap(), 2);

        store.delete_session("s1").unwrap();

        // The counter row was dropped, so a fresh session reusing the id starts
        // back at 1 rather than continuing the deleted session's sequence.
        assert_eq!(store.next_changes_rev("s1").unwrap(), 1);
    }

    #[test]
    fn delete_session_also_removes_its_pull_request_rows() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.upsert_session(&test_session("s2", now, now)).unwrap();
        seed_every_pr_table(&store, "s1");
        seed_every_pr_table(&store, "s2");
        store.set_minted_branch_rename("s1", "renamed").unwrap();

        store.delete_session("s1").unwrap();

        // The declared FK cascades never fire (PRAGMA foreign_keys is off), so
        // the explicit deletes are what keep a later session reusing the id
        // from inheriting pull requests, a detach or names it never had.
        for table in PR_TABLES {
            assert_eq!(rows_for(&store, table, "s1"), 0, "{table}");
            assert_eq!(rows_for(&store, table, "s2"), 1, "{table} of another agent");
        }
        assert_eq!(
            store.load_minted_branch_renames().unwrap(),
            Vec::<(String, String)>::new()
        );
    }

    #[test]
    fn a_minted_branch_rename_is_read_for_its_own_session_only() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.upsert_session(&test_session("s2", now, now)).unwrap();
        store.set_minted_branch_rename("s1", "renamed-1").unwrap();
        store.set_minted_branch_rename("s2", "renamed-2").unwrap();

        assert_eq!(
            store.load_minted_branch_rename("s2").unwrap().as_deref(),
            Some("renamed-2")
        );
        assert_eq!(store.load_minted_branch_rename("s3").unwrap(), None);
    }

    #[test]
    fn remove_project_records_clears_project_sessions_and_prs_atomically() {
        let store = test_store();
        let now = Utc::now();
        let p1 = ProjectConfig {
            id: "p1".to_string(),
            path: "/tmp/p1".to_string(),
            name: Some("p1".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
        };
        let p2 = ProjectConfig {
            id: "p2".to_string(),
            path: "/tmp/p2".to_string(),
            name: Some("p2".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::new(),
        };
        store.upsert_project(&p1).unwrap();
        store.upsert_project(&p2).unwrap();
        store
            .upsert_session(&test_session_in("a", "p1", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("b", "p1", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("c", "p2", now, now))
            .unwrap();
        // Pull-request state for one of p1's sessions and for p2's, so the
        // removal is proven to drop exactly its own project's rows.
        seed_every_pr_table(&store, "a");
        seed_every_pr_table(&store, "c");
        store.set_minted_branch_rename("b", "renamed-b").unwrap();
        store.set_minted_branch_rename("c", "renamed-c").unwrap();
        // Advance a changed-files rev for one of p1's sessions so there is a
        // `changes_rev` row to prove the bulk removal drops it too.
        assert_eq!(store.next_changes_rev("a").unwrap(), 1);
        assert_eq!(store.next_changes_rev("a").unwrap(), 2);

        let removed = store.remove_project_records("p1").unwrap();

        assert_eq!(removed.len(), 2);
        assert!(removed.contains(&"a".to_string()));
        assert!(removed.contains(&"b".to_string()));
        let remaining: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(remaining, vec!["c".to_string()]);
        for table in PR_TABLES {
            assert_eq!(rows_for(&store, table, "a"), 0, "{table}");
            assert_eq!(
                rows_for(&store, table, "c"),
                1,
                "{table} of the other project"
            );
        }
        assert_eq!(
            store.load_minted_branch_renames().unwrap(),
            vec![("c".to_string(), "renamed-c".to_string())]
        );
        // The project row itself is deleted in the same transaction: only p2
        // remains, so a removal cannot leave a row that reappears on restart.
        let project_ids: Vec<String> = store
            .load_projects()
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(project_ids, vec!["p2".to_string()]);
        // The deleted session's changes_rev row is gone: a fresh session reusing
        // the id starts back at 1 rather than continuing the deleted sequence.
        assert_eq!(store.next_changes_rev("a").unwrap(), 1);
    }

    #[test]
    fn new_sessions_land_at_top_of_their_project() {
        let store = test_store();
        let now = Utc::now();

        // Insert three sessions into the same project. Each new insert takes the
        // top slot (sort_order = current min - 1), so the load order is the
        // reverse of the insertion order regardless of updated_at.
        let s1 = test_session("a", now - Duration::hours(3), now - Duration::hours(3));
        let s2 = test_session("b", now - Duration::hours(2), now - Duration::hours(1));
        let s3 = test_session("c", now - Duration::hours(1), now - Duration::hours(2));

        store.upsert_session(&s1).unwrap();
        store.upsert_session(&s2).unwrap();
        store.upsert_session(&s3).unwrap();

        let loaded = store.load_sessions().unwrap();
        let ids: Vec<&str> = loaded.iter().map(|s| s.id.as_str()).collect();

        assert_eq!(ids, vec!["c", "b", "a"]);
    }

    #[test]
    fn upsert_existing_session_preserves_sort_order() {
        let store = test_store();
        let now = Utc::now();

        let s1 = test_session("a", now - Duration::hours(2), now - Duration::hours(2));
        let s2 = test_session("b", now - Duration::hours(1), now - Duration::hours(1));

        store.upsert_session(&s1).unwrap();
        store.upsert_session(&s2).unwrap();

        // After two inserts the order is b (top), a. Re-upserting an existing
        // session must NOT touch its sort_order (the on-conflict set omits it).
        store.upsert_session(&s1).unwrap();

        let loaded = store.load_sessions().unwrap();
        let ids: Vec<&str> = loaded.iter().map(|s| s.id.as_str()).collect();

        assert_eq!(ids, vec!["b", "a"]);
    }

    #[test]
    fn started_providers_round_trip() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("started", now, now);
        session.started_providers = vec!["claude".to_string(), "codex".to_string()];

        store.upsert_session(&session).unwrap();

        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].started_providers,
            vec!["claude".to_string(), "codex".to_string()]
        );
    }
    #[test]
    fn projects_round_trip_all_project_fields() {
        let store = test_store();
        let project = ProjectConfig {
            id: "project-1".to_string(),
            path: "$CODE/dux".to_string(),
            name: Some("dux".to_string()),
            default_provider: Some("codex".to_string()),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: Some(false),
            startup_command: Some("npm install".to_string()),
            env: BTreeMap::from([("EDITOR".to_string(), "true".to_string())]),
        };

        store.upsert_project(&project).unwrap();

        let loaded = store.load_projects().unwrap();
        assert_eq!(loaded, vec![project]);
    }

    /// Each change reads the set as saved, so two changes of different
    /// variables made from the same starting set both land, and a project that
    /// is gone is left alone.
    #[test]
    fn a_project_env_change_sets_and_removes_only_the_variables_it_names() {
        let store = test_store();
        let project = ProjectConfig {
            id: "project-1".to_string(),
            path: "/repo".to_string(),
            name: Some("dux".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::from([
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "2".to_string()),
            ]),
        };
        store.upsert_project(&project).unwrap();

        store
            .change_project_env(
                "project-1",
                &BTreeMap::from([("X".to_string(), Some("shell".to_string()))]),
            )
            .unwrap();
        store
            .change_project_env(
                "project-1",
                &BTreeMap::from([
                    ("A".to_string(), None),
                    ("B".to_string(), Some("3".to_string())),
                ]),
            )
            .unwrap();
        store
            .change_project_env(
                "no-such-project",
                &BTreeMap::from([("Y".to_string(), Some("y".to_string()))]),
            )
            .unwrap();

        assert_eq!(
            store.load_projects().unwrap(),
            vec![ProjectConfig {
                env: BTreeMap::from([
                    ("B".to_string(), "3".to_string()),
                    ("X".to_string(), "shell".to_string()),
                ]),
                ..project
            }]
        );
    }

    /// A variable change waits for another connection's write and then lands,
    /// rather than being refused because that write committed after it read.
    #[test]
    fn a_project_env_change_waits_for_another_writer_and_lands() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let store = SessionStore::open(&db).unwrap();
        let project = ProjectConfig {
            id: "project-1".to_string(),
            path: "/repo".to_string(),
            name: Some("dux".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::from([("A".to_string(), "1".to_string())]),
        };
        store.upsert_project(&project).unwrap();

        let (locked_tx, locked_rx) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn({
            let db = db.clone();
            move || {
                let other = Connection::open(&db).unwrap();
                other.execute_batch("begin immediate").unwrap();
                other
                    .execute(
                        "update projects set startup_command = 'make' where id = 'project-1'",
                        [],
                    )
                    .unwrap();
                locked_tx.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(300));
                other.execute_batch("commit").unwrap();
            }
        });
        locked_rx.recv().unwrap();

        store
            .change_project_env(
                "project-1",
                &BTreeMap::from([("X".to_string(), Some("shell".to_string()))]),
            )
            .unwrap();
        other.join().unwrap();

        let saved = store.load_projects().unwrap();
        assert_eq!(saved[0].startup_command.as_deref(), Some("make"));
        assert_eq!(
            saved[0].env,
            BTreeMap::from([
                ("A".to_string(), "1".to_string()),
                ("X".to_string(), "shell".to_string()),
            ])
        );
    }

    #[test]
    fn updating_a_project_base_rewrites_only_that_field() {
        let store = test_store();
        let project = ProjectConfig {
            id: "project-1".to_string(),
            path: "/repo".to_string(),
            name: Some("dux".to_string()),
            default_provider: Some("codex".to_string()),
            leading_branch: Some("feature".to_string()),
            auto_reopen_agents: Some(false),
            startup_command: Some("npm install".to_string()),
            env: BTreeMap::from([("EDITOR".to_string(), "true".to_string())]),
        };
        store.upsert_project(&project).unwrap();

        store
            .update_project_leading_branch("project-1", "main")
            .unwrap();

        let loaded = store.load_projects().unwrap();
        assert_eq!(
            loaded,
            vec![ProjectConfig {
                leading_branch: Some("main".to_string()),
                ..project
            }]
        );
    }

    #[test]
    fn updating_the_base_of_a_project_that_is_not_there_is_an_error() {
        let store = test_store();

        let err = store
            .update_project_leading_branch("no-such-project", "main")
            .expect_err("a write that touched nothing must not read as saved");

        assert!(format!("{err:#}").contains("no-such-project"), "{err:#}");
    }

    #[test]
    fn project_path_conflict_keeps_existing_id() {
        let store = test_store();
        store
            .upsert_project(&ProjectConfig {
                id: "stable-id".to_string(),
                path: "/repo".to_string(),
                name: Some("old".to_string()),
                default_provider: None,
                leading_branch: Some("main".to_string()),
                auto_reopen_agents: None,
                startup_command: None,
                env: BTreeMap::default(),
            })
            .unwrap();

        store
            .upsert_project(&ProjectConfig {
                id: "new-id".to_string(),
                path: "/repo".to_string(),
                name: Some("new".to_string()),
                default_provider: Some("claude".to_string()),
                leading_branch: Some("trunk".to_string()),
                auto_reopen_agents: Some(false),
                startup_command: Some("echo setup".to_string()),
                env: BTreeMap::from([("API_KEY".to_string(), "${FOO_API_KEY}".to_string())]),
            })
            .unwrap();

        let loaded = store.load_projects().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "stable-id");
        assert_eq!(loaded[0].name.as_deref(), Some("new"));
        assert_eq!(loaded[0].default_provider.as_deref(), Some("claude"));
        assert_eq!(loaded[0].leading_branch.as_deref(), Some("trunk"));
        assert_eq!(loaded[0].auto_reopen_agents, Some(false));
        assert_eq!(loaded[0].startup_command.as_deref(), Some("echo setup"));
        assert_eq!(
            loaded[0].env.get("API_KEY").map(String::as_str),
            Some("${FOO_API_KEY}")
        );
    }

    #[test]
    fn auto_reopen_fields_round_trip() {
        let store = test_store();
        let now = Utc::now();
        let mut session = test_session("auto", now, now);
        session.desired_running = true;
        session.auto_reopen_enabled = false;

        store.upsert_session(&session).unwrap();

        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(loaded[0].desired_running);
        assert!(!loaded[0].auto_reopen_enabled);

        store
            .set_auto_reopen_enabled("auto", crate::model::AutoReopen::Enabled)
            .unwrap();
        store
            .set_desired_running("auto", crate::model::DesiredRunning::Stopped)
            .unwrap();
        let loaded = store.load_sessions().unwrap();
        assert!(!loaded[0].desired_running);
        assert!(loaded[0].auto_reopen_enabled);
    }

    #[test]
    fn last_focused_tab_is_null_on_a_fresh_row_and_round_trips_through_the_setter() {
        let store = test_store();
        let now = Utc::now();
        store.upsert_session(&test_session("s1", now, now)).unwrap();

        // Fresh row: NULL, i.e. "no memory recorded".
        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded[0].last_focused_tab, None);

        store.set_last_focused_tab("s1", Some("t1")).unwrap();
        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded[0].last_focused_tab.as_deref(), Some("t1"));

        // Setting None clears it back to NULL.
        store.set_last_focused_tab("s1", None).unwrap();
        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded[0].last_focused_tab, None);
    }

    #[test]
    fn last_focused_tab_survives_upsert_session_status_churn() {
        // Locks in the "omit from SET/INSERT lists" decision: re-upserting an
        // existing session (simulating a status change or config-reload churn)
        // must never clobber a previously remembered focused tab, exactly like
        // `sort_order`.
        let store = test_store();
        let now = Utc::now();
        let session = test_session("s1", now, now);
        store.upsert_session(&session).unwrap();
        store.set_last_focused_tab("s1", Some("t1")).unwrap();

        // Re-upsert with an unrelated field changed, like a status transition.
        let mut churned = session;
        churned.status = SessionStatus::Detached;
        churned.updated_at = Utc::now();
        store.upsert_session(&churned).unwrap();

        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded[0].last_focused_tab.as_deref(), Some("t1"));
    }

    #[test]
    fn last_focused_tab_column_migration_is_idempotent() {
        let store = test_store();
        // migrate() ran in open(); a second migrate is a no-op and the column
        // stays present and nullable.
        store.migrate().unwrap();
        store
            .upsert_session(&test_session("s1", Utc::now(), Utc::now()))
            .unwrap();
        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].last_focused_tab, None);
    }

    #[test]
    fn auto_reopen_fields_migrate_from_old_database() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r"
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
            insert into agent_sessions (
                id, project_id, provider, source_branch, branch_name,
                worktree_path, title, project_path, status, created_at, updated_at
            ) values (
                'old', 'proj', 'claude', 'main', 'agent', '/tmp/agent',
                null, null, 'detached', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
            );
            ",
        )
        .unwrap();

        let store = SessionStore::with_connection(conn);
        store.migrate().unwrap();

        let loaded = store.load_sessions().unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].desired_running);
        assert!(loaded[0].auto_reopen_enabled);
    }

    #[test]
    fn initial_branch_round_trips_through_storage() {
        let store = test_store();
        let now = Utc::now();
        let mut s = test_session("id1", now, now);
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "renamed".into();
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .initial_branch = "born-on".into();
        store.upsert_session(&s).unwrap();

        let loaded = store.load_sessions().unwrap();
        let got = loaded.iter().find(|s| s.id == "id1").expect("stored id1");
        assert_eq!(
            got.initial_branch().expect("managed test session"),
            "born-on"
        );
        assert_eq!(got.branch_name().expect("managed test session"), "renamed");
    }

    #[test]
    fn branch_provenance_round_trips_through_storage() {
        let store = test_store();
        let now = Utc::now();
        let cases = [
            ("created", crate::model::BranchProvenance::CreatedByDux),
            ("attached", crate::model::BranchProvenance::AttachedExisting),
            ("adopted", crate::model::BranchProvenance::Adopted),
        ];
        for (id, provenance) in cases {
            let mut s = test_session(id, now, now);
            s.workspace
                .as_managed_mut()
                .expect("managed test session")
                .branch_provenance = provenance;
            store.upsert_session(&s).unwrap();
        }

        let loaded = store.load_sessions().unwrap();
        for (id, provenance) in cases {
            let got = loaded.iter().find(|s| s.id == id).expect("stored row");
            assert_eq!(
                got.branch_provenance().expect("managed test session"),
                provenance
            );
        }
    }

    #[test]
    fn branch_provenance_survives_a_re_upsert_of_an_existing_session() {
        // Provenance is decided once, at creation. An UPDATE that could rewrite
        // it is an UPDATE that could turn the user's pre-existing branch into
        // one dux believes it owns and force-deletes on the next delete, so the
        // column is deliberately absent from `upsert_session`'s SET list.
        let store = test_store();
        let now = Utc::now();
        let mut s = test_session("id1", now, now);
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::AttachedExisting;
        store.upsert_session(&s).unwrap();

        // A later status-churn upsert claiming the branch is dux's must not stick.
        s.workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_provenance = crate::model::BranchProvenance::CreatedByDux;
        s.status = SessionStatus::Detached;
        store.upsert_session(&s).unwrap();

        let loaded = store.load_sessions().unwrap();
        let got = loaded.iter().find(|s| s.id == "id1").expect("stored id1");
        assert_eq!(
            got.branch_provenance().expect("managed test session"),
            crate::model::BranchProvenance::AttachedExisting,
            "re-upserting a session must never rewrite its recorded provenance"
        );
        assert_eq!(
            got.status,
            SessionStatus::Detached,
            "the rest still updates"
        );
    }

    #[test]
    fn legacy_rows_arrive_as_created_by_dux() {
        // The migration default preserves exactly today's behavior for agents
        // that predate the column: their branches are still cleaned up.
        let store = legacy_store_with_sessions(&[("feat-x", "p1", "2026-01-01T00:00:00Z")]);
        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "feat-x").expect("row");
        assert_eq!(
            s.branch_provenance().expect("managed test session"),
            crate::model::BranchProvenance::CreatedByDux
        );
    }

    #[test]
    fn adding_the_branch_provenance_column_twice_is_a_no_op() {
        let store = test_store();
        // `migrate()` runs on every open(); the second ALTER must be tolerated.
        store.migrate().unwrap();
        assert!(
            !ensure_column(
                &store.conn,
                "agent_sessions",
                "branch_provenance",
                "text not null default 'created'"
            )
            .unwrap(),
            "the column already exists, so ensure_column must report no change"
        );
    }

    #[test]
    fn an_unknown_provenance_value_is_not_treated_as_created() {
        // A future binary may write a variant this one has never heard of.
        // Guessing "dux made it" would force-delete a branch on that guess.
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session("id1", now, now))
            .unwrap();
        store
            .conn
            .execute(
                "update agent_sessions set branch_provenance = 'borrowed-from-the-future'",
                [],
            )
            .unwrap();

        let loaded = store.load_sessions().unwrap();
        assert!(
            !loaded[0].workspace.dux_may_delete_branch(),
            "an unrecognized provenance must keep the branch"
        );
    }

    #[test]
    fn migration_backfills_null_titles_from_branch_name() {
        // A legacy row inserted the old way (title NULL) gets its title frozen to
        // the current branch on open, so the displayed name can never drift.
        let store = legacy_store_with_sessions(&[("feat-x", "p1", "2026-01-01T00:00:00Z")]);
        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "feat-x").expect("row");
        // legacy_store_with_sessions sets branch_name == id.
        assert_eq!(s.title.as_deref(), Some("feat-x"));
    }

    #[test]
    fn migration_backfills_initial_branch_from_branch_name() {
        // A legacy row predating the initial_branch column has it backfilled to
        // the current branch (the best available birth branch).
        let store = legacy_store_with_sessions(&[("feat-x", "p1", "2026-01-01T00:00:00Z")]);
        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "feat-x").expect("row");
        assert_eq!(s.initial_branch().expect("managed test session"), "feat-x");
    }

    #[test]
    fn second_migrate_does_not_freeze_a_null_title_inserted_after_upgrade() {
        // The title/initial_branch backfills must run EXACTLY ONCE
        // (when the initial_branch column is first added), not on every open().
        // A store built by legacy_store_with_sessions has already migrated once,
        // so the initial_branch column now exists. Insert a fresh auto-named
        // agent (title NULL, intentionally, so its display tracks the branch),
        // then migrate() again (simulating a later startup / config reload). The
        // second migration must NOT re-run the backfill and freeze the NULL title.
        let store = legacy_store_with_sessions(&[("feat-x", "p1", "2026-01-01T00:00:00Z")]);
        let mut fresh = test_session("auto-named", Utc::now(), Utc::now());
        fresh
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .project_id = "p1".into();
        fresh
            .workspace
            .as_managed_mut()
            .expect("managed test session")
            .branch_name = "pet-name".into();
        fresh.title = None;
        store.upsert_session(&fresh).unwrap();

        // A second open()/migrate() must be a no-op for the backfills.
        store.migrate().unwrap();

        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "auto-named").expect("row");
        assert_eq!(
            s.title, None,
            "a NULL title inserted after the one-time upgrade must not be frozen"
        );
    }

    #[test]
    fn migrate_self_heals_a_stranded_empty_initial_branch() {
        // A row left with initial_branch='' (e.g. stranded by a crash between the
        // ALTER and the backfill, or a downgrade→re-upgrade window) must be
        // self-healed by the idempotent, ungated backfill on the next migrate().
        let store = legacy_store_with_sessions(&[("feat-x", "p1", "2026-01-01T00:00:00Z")]);
        // Force the stranded state directly, bypassing normal inserts.
        store
            .conn
            .execute(
                "update agent_sessions set initial_branch = '' where id = 'feat-x'",
                [],
            )
            .unwrap();

        store.migrate().unwrap();

        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "feat-x").expect("row");
        assert_eq!(
            s.initial_branch().expect("managed test session"),
            "feat-x",
            "an empty initial_branch must be self-healed to branch_name on migrate()"
        );
    }

    #[test]
    fn ensure_column_returns_false_when_column_already_exists() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("create table t (id text primary key, extra text);")
            .unwrap();
        assert!(
            !ensure_column(&conn, "t", "extra", "text").unwrap(),
            "an existing column must report Ok(false)"
        );
        assert!(ensure_column(&conn, "t", "brand_new", "text").unwrap());
    }

    #[test]
    fn duplicate_column_error_is_classified() {
        // Exercise the concurrent-add tolerance path: a raw ALTER on an existing
        // column raises SQLite's "duplicate column name" error, which
        // ensure_column swallows as Ok(false).
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("create table t (id text primary key, extra text);")
            .unwrap();
        let err = conn
            .execute("alter table t add column extra text", [])
            .unwrap_err();
        assert!(
            is_duplicate_column_error(&err),
            "expected a duplicate-column classification, got: {err}"
        );
    }

    #[test]
    fn ensure_column_tolerates_column_added_by_another_connection() {
        // Cross-connection duplicate-column tolerance (the real-world race the
        // autocommit ALTER guards against): once one connection has committed
        // the column, a SECOND connection's ensure_column must report Ok(false)
        // and not error. This is the on-disk two-connection variant of the
        // concurrent first-boot add.
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("t.sqlite3");
        let conn1 = Connection::open(&db).unwrap();
        conn1
            .execute_batch("create table t (id text primary key);")
            .unwrap();
        assert!(
            ensure_column(&conn1, "t", "c", "text").unwrap(),
            "first add"
        );

        let conn2 = Connection::open(&db).unwrap();
        assert!(
            !ensure_column(&conn2, "t", "c", "text").unwrap(),
            "a second connection must tolerate the already-present column as Ok(false)"
        );
    }

    #[test]
    fn reopening_same_db_file_remigrates_cleanly() {
        // With the initial_branch ALTER moved to autocommit,
        // re-opening the same on-disk DB re-runs migrate() and every
        // ensure_column hits already-present without hard-failing open().
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        {
            let _s = SessionStore::open(&db).unwrap();
        }
        // A second open() must succeed (no SQLITE_BUSY_SNAPSHOT / duplicate-column
        // hard failure on the re-run migration).
        let _s = SessionStore::open(&db).unwrap();
    }

    #[test]
    fn migrate_reheals_stranded_all_zero_sort_order() {
        // A crash between the (autocommitted) sort_order ALTER and
        // its backfill strands every row at 0. The previous gating (only when
        // ensure_column just added the column) skipped the backfill forever on
        // the next boot. Now migrate() detects the stranded fingerprint (a
        // project with 2+ sessions all at 0) and re-runs the backfill.
        let store = legacy_store_with_sessions(&[
            ("p1-old", "p1", "2026-01-01T00:00:00Z"),
            ("p1-new", "p1", "2026-03-01T00:00:00Z"),
        ]);
        // Simulate the stranded half-migration: column present, all rows at 0.
        store
            .conn
            .execute("update agent_sessions set sort_order = 0", [])
            .unwrap();
        assert!(
            SessionStore::session_sort_order_needs_backfill(&store.conn).unwrap(),
            "two same-project sessions both at 0 must read as stranded"
        );

        store.migrate().unwrap();

        // The stored value changed (proving the backfill re-ran, not just the
        // load-time all-zero fallback): older session sorts to position 1.
        let so_old: i64 = store
            .conn
            .query_row(
                "select sort_order from agent_sessions where id = 'p1-old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let so_new: i64 = store
            .conn
            .query_row(
                "select sort_order from agent_sessions where id = 'p1-new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!((so_new, so_old), (0, 1), "updated_at DESC → new=0, old=1");
        assert!(!SessionStore::session_sort_order_needs_backfill(&store.conn).unwrap());
    }

    /// A second connection reorders the agents and commits while this one is
    /// waiting to backfill a stranded all-zero table. The backfill must judge
    /// the table as it is once it holds the lock, and leave that reorder alone.
    #[test]
    fn a_position_backfill_waiting_on_another_connection_keeps_its_reorder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        let store = SessionStore::open(&path).unwrap();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("old", "p1", now, now - Duration::hours(2)))
            .unwrap();
        store
            .upsert_session(&test_session_in("new", "p1", now, now - Duration::hours(1)))
            .unwrap();
        store
            .conn
            .execute("update agent_sessions set sort_order = 0", [])
            .unwrap();
        // Backfilled on its own, this table would be new=0, old=1.
        let other = Connection::open(&path).unwrap();
        let tx = immediate_tx(&other).unwrap();
        tx.execute(
            "update agent_sessions set sort_order = 0 where id = 'old'",
            [],
        )
        .unwrap();
        tx.execute(
            "update agent_sessions set sort_order = 1 where id = 'new'",
            [],
        )
        .unwrap();

        let waiting = std::thread::spawn(move || {
            store.backfill_session_sort_order().unwrap();
            store
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        tx.commit().unwrap();
        let store = waiting.join().unwrap();

        let ids: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["old", "new"]);
    }

    #[test]
    fn duplicate_sort_order_triggers_global_backfill_then_settles() {
        // The flat model needs a GLOBAL total order. Two sessions in different
        // projects both at sort_order 0 (legacy per-project numbering) is NOT a
        // valid global order, so the backfill must run to give them distinct
        // positions, then never re-run once globalized.
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("solo-a", "pA", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("solo-b", "pB", now, now))
            .unwrap();
        store
            .conn
            .execute("update agent_sessions set sort_order = 0", [])
            .unwrap();
        assert!(
            SessionStore::session_sort_order_needs_backfill(&store.conn).unwrap(),
            "a shared sort_order is not a global total order"
        );

        store.backfill_session_sort_order().unwrap();
        assert!(
            !SessionStore::session_sort_order_needs_backfill(&store.conn).unwrap(),
            "a globalized order is distinct and never re-runs"
        );
        let distinct: i64 = store
            .conn
            .query_row(
                "select count(distinct sort_order) from agent_sessions",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(distinct, 2, "every session gets a distinct global position");
    }

    #[test]
    fn migration_never_overwrites_an_existing_non_null_title() {
        // A legacy row that already carries a user-authored title must keep it
        // through the one-time backfill (the `title IS NULL` guard protects it).
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r"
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
            ",
        )
        .unwrap();
        conn.execute(
            r"
            insert into agent_sessions (
                id, project_id, provider, source_branch, branch_name,
                worktree_path, title, project_path, status, created_at, updated_at
            ) values ('id1', 'p1', 'claude', 'main', 'feat-x', '/tmp/x',
                      'My Named Agent', null, 'detached',
                      '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')
            ",
            [],
        )
        .unwrap();
        let store = SessionStore::with_connection(conn);
        store.migrate().unwrap();

        let loaded = store.load_sessions().unwrap();
        let s = loaded.iter().find(|s| s.id == "id1").expect("row");
        assert_eq!(
            s.title.as_deref(),
            Some("My Named Agent"),
            "an already-set title must never be overwritten by the backfill"
        );
    }

    /// Builds a legacy `agent_sessions` table (no `sort_order` column) and seeds
    /// it with rows so the migration's backfill has something to number.
    fn legacy_store_with_sessions(rows: &[(&str, &str, &str)]) -> SessionStore {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r"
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
            ",
        )
        .unwrap();
        for (id, project_id, updated_at) in rows {
            conn.execute(
                r"
                insert into agent_sessions (
                    id, project_id, provider, source_branch, branch_name,
                    worktree_path, title, project_path, status, created_at, updated_at
                ) values (?1, ?2, 'claude', 'main', ?1, '/tmp/x', null, null, 'detached', ?3, ?3)
                ",
                params![id, project_id, updated_at],
            )
            .unwrap();
        }
        let store = SessionStore::with_connection(conn);
        store.migrate().unwrap();
        store
    }

    #[test]
    fn migration_backfill_preserves_updated_at_desc_order_per_project() {
        // Two projects, interleaved updated_at values. After backfill, each
        // project's sessions must be numbered 0..n following updated_at DESC,
        // and load_sessions (sort_order asc, updated_at desc) must reflect that.
        let store = legacy_store_with_sessions(&[
            ("p1-old", "p1", "2026-01-01T00:00:00Z"),
            ("p1-new", "p1", "2026-03-01T00:00:00Z"),
            ("p1-mid", "p1", "2026-02-01T00:00:00Z"),
            ("p2-new", "p2", "2026-05-01T00:00:00Z"),
            ("p2-old", "p2", "2026-04-01T00:00:00Z"),
        ]);

        let loaded = store.load_sessions().unwrap();
        let ordered: Vec<(&str, &str)> = loaded
            .iter()
            .map(|s| (s.project_id().expect("managed test session"), s.id.as_str()))
            .collect();

        // Group the loaded ids by project and assert each project's internal
        // order is updated_at DESC. (Cross-project interleaving in the global
        // Vec is not meaningful: the UI groups by project.)
        let p1: Vec<&str> = ordered
            .iter()
            .filter(|(p, _)| *p == "p1")
            .map(|(_, id)| *id)
            .collect();
        let p2: Vec<&str> = ordered
            .iter()
            .filter(|(p, _)| *p == "p2")
            .map(|(_, id)| *id)
            .collect();
        assert_eq!(p1, vec!["p1-new", "p1-mid", "p1-old"]);
        assert_eq!(p2, vec!["p2-new", "p2-old"]);
    }

    #[test]
    fn set_global_session_order_assigns_zero_to_n_positions() {
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in("a", "proj", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("b", "proj", now, now))
            .unwrap();
        store
            .upsert_session(&test_session_in("c", "proj", now, now))
            .unwrap();

        // Reorder to a, b, c (explicitly) and confirm load order matches.
        store
            .set_global_session_order(&["a".into(), "b".into(), "c".into()])
            .unwrap();
        let ids: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        // Reorder again to a different order; positions are reassigned 0..n.
        store
            .set_global_session_order(&["c".into(), "a".into(), "b".into()])
            .unwrap();
        let ids: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["c", "a", "b"]);
    }

    #[test]
    fn set_global_session_order_does_not_touch_updated_at() {
        let store = test_store();
        let original = Utc::now() - chrono::Duration::hours(5);
        store
            .upsert_session(&test_session_in("a", "proj", original, original))
            .unwrap();
        store
            .upsert_session(&test_session_in("b", "proj", original, original))
            .unwrap();

        store
            .set_global_session_order(&["a".into(), "b".into()])
            .unwrap();

        let loaded = store.load_sessions().unwrap();
        for session in loaded {
            assert_eq!(
                session.updated_at.timestamp(),
                original.timestamp(),
                "reorder must not bump updated_at for {}",
                session.id
            );
        }
    }

    #[test]
    fn reorder_projects_assigns_zero_to_n_positions() {
        let store = test_store();
        let mk = |id: &str| ProjectConfig {
            id: id.to_string(),
            path: format!("/repo/{id}"),
            name: Some(id.to_string()),
            default_provider: None,
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: BTreeMap::default(),
        };
        store.upsert_project(&mk("a")).unwrap();
        store.upsert_project(&mk("b")).unwrap();
        store.upsert_project(&mk("c")).unwrap();

        store
            .reorder_projects(&["c".into(), "a".into(), "b".into()])
            .unwrap();
        let ids: Vec<String> = store
            .load_projects()
            .unwrap()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(ids, vec!["c", "a", "b"]);
    }

    #[test]
    fn load_sessions_tie_break_falls_back_to_updated_at_desc() {
        // Two sessions sharing the same sort_order tie-break by updated_at DESC.
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in(
                "older",
                "proj",
                now,
                now - Duration::hours(2),
            ))
            .unwrap();
        store
            .upsert_session(&test_session_in(
                "newer",
                "proj",
                now,
                now - Duration::hours(1),
            ))
            .unwrap();
        // Force both to the same sort_order so only the tie-break differs.
        store
            .conn
            .execute("update agent_sessions set sort_order = 0", [])
            .unwrap();

        let ids: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["newer", "older"]);
    }

    #[test]
    fn min_session_sort_order_overall_reports_top_position() {
        let store = test_store();
        let now = Utc::now();
        assert_eq!(store.min_session_sort_order_overall().unwrap(), None);
        store
            .upsert_session(&test_session_in("a", "proj", now, now))
            .unwrap(); // sort_order 0
        store
            .upsert_session(&test_session_in("b", "proj", now, now))
            .unwrap(); // sort_order -1
        assert_eq!(store.min_session_sort_order_overall().unwrap(), Some(-1));
    }

    #[test]
    fn half_upgrade_all_zero_sort_orders_fall_back_to_legacy_order() {
        // Simulates the crash window where the sort_order column was added but
        // the one-time backfill never ran (on the next start `ensure_column`
        // reports "already present", so the backfill is permanently skipped):
        // every row ties at 0, and load_sessions must fall back to the legacy
        // updated_at DESC order. New sessions must still land on top at -1,
        // and the first explicit reorder self-heals positions to 0..n.
        let store = test_store();
        let now = Utc::now();
        store
            .upsert_session(&test_session_in(
                "old",
                "proj",
                now - Duration::minutes(10),
                now - Duration::minutes(10),
            ))
            .unwrap();
        store
            .upsert_session(&test_session_in("new", "proj", now, now))
            .unwrap();
        // Flatten every position to 0: the half-upgraded state.
        store
            .conn
            .execute("update agent_sessions set sort_order = 0", [])
            .unwrap();

        let ids: Vec<String> = store
            .load_sessions()
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, ["new", "old"]); // updated_at DESC tie-break

        store
            .upsert_session(&test_session_in("fresh", "proj", now, now))
            .unwrap();
        let first = store.load_sessions().unwrap().remove(0);
        assert_eq!(first.id, "fresh"); // -1 sorts above the zeros
    }

    /// Each tab's conversation rows after one provider save of `renames`
    /// (old name to new) and `deleted` (old names), as (tab, provider, id).
    fn conversations_after_save(
        rows: &[(&str, &str, &str)],
        renames: &[(&str, &str)],
        deleted: &[&str],
    ) -> Vec<(String, String, String)> {
        let store = test_store();
        for (tab, provider, id) in rows {
            store
                .put_tab_conversation(&TabConversation {
                    tab_id: (*tab).to_string(),
                    provider: (*provider).to_string(),
                    cli: "copilot".to_string(),
                    conversation_id: Some((*id).to_string()),
                    used: true,
                    continue_once: false,
                })
                .unwrap();
        }
        let renames: HashMap<String, String> = renames
            .iter()
            .map(|(from, to)| ((*from).to_string(), (*to).to_string()))
            .collect();
        let deleted: HashSet<&str> = deleted.iter().copied().collect();
        store
            .prepare_rewrite_providers(&renames, &renames, &deleted, Utc::now())
            .unwrap()
            .commit()
            .unwrap();
        store
            .tab_conversations()
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.tab_id,
                    row.provider,
                    row.conversation_id.unwrap_or_default(),
                )
            })
            .collect()
    }

    fn triples(rows: &[(&str, &str, &str)]) -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(t, p, i)| ((*t).to_string(), (*p).to_string(), (*i).to_string()))
            .collect()
    }

    #[test]
    fn removing_an_agent_or_a_project_leaves_none_of_their_tabs_conversations() {
        let store = test_store();
        let now = Utc::now();
        for (id, project) in [("a", "proj"), ("b", "proj"), ("c", "other")] {
            store
                .create_session(&test_session_in(id, project, now, now))
                .unwrap();
        }
        store
            .insert_agent_tab(&test_tab("a-extra", "a", 1))
            .unwrap();
        for tab in ["a-slot", "a-extra", "b-slot", "c-slot"] {
            store
                .put_tab_conversation(&TabConversation {
                    tab_id: tab.to_string(),
                    provider: "copilot".to_string(),
                    cli: "copilot".to_string(),
                    conversation_id: Some(format!("{tab}-id")),
                    used: true,
                    continue_once: false,
                })
                .unwrap();
        }
        let tabs = |store: &SessionStore| -> Vec<String> {
            store
                .tab_conversations()
                .unwrap()
                .into_iter()
                .map(|row| row.tab_id)
                .collect()
        };
        store.delete_session("a").unwrap();
        assert_eq!(tabs(&store), ["b-slot", "c-slot"]);
        store.remove_project_records("proj").unwrap();
        assert_eq!(tabs(&store), ["c-slot"]);
    }

    #[test]
    fn a_rename_into_a_name_deleted_in_the_same_save_keeps_the_renamed_conversation() {
        assert_eq!(
            conversations_after_save(
                &[("t1", "a", "from-a"), ("t1", "b", "from-old-b")],
                &[("a", "b")],
                &["b"],
            ),
            triples(&[("t1", "b", "from-a")])
        );
    }

    #[test]
    fn swapping_two_provider_names_keeps_each_tab_with_its_own_conversation() {
        assert_eq!(
            conversations_after_save(
                &[("t1", "a", "one"), ("t1", "b", "two"), ("t2", "b", "three")],
                &[("a", "b"), ("b", "a")],
                &[],
            ),
            triples(&[("t1", "a", "two"), ("t1", "b", "one"), ("t2", "a", "three")])
        );
    }

    #[test]
    fn a_chain_of_renames_moves_each_conversation_one_step() {
        for _ in 0..8 {
            // A map's order changes between runs; the result must not.
            assert_eq!(
                conversations_after_save(
                    &[("t1", "a", "one"), ("t1", "b", "two"), ("t2", "c", "three")],
                    &[("a", "b"), ("b", "c"), ("c", "d")],
                    &[],
                ),
                triples(&[("t1", "b", "one"), ("t1", "c", "two"), ("t2", "d", "three")])
            );
        }
    }
}

#[cfg(test)]
mod pr_tests {
    use super::*;
    use crate::model::{AgentPr, PrInfo, PrPrefs, PrState};

    fn found(owner_repo: &str, number: u64, state: PrState) -> AgentPr {
        AgentPr::found(
            &PrInfo {
                number,
                state,
                title: format!("PR {number}"),
                host: "github.com".to_string(),
                owner_repo: owner_repo.to_string(),
                url: format!("https://github.com/{owner_repo}/pull/{number}"),
                ..PrInfo::default()
            },
            Utc::now(),
        )
    }

    #[test]
    fn an_agents_pull_requests_and_preferences_round_trip_a_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let now = Utc::now();
        let mut draft = found("ada/widget", 77, PrState::Draft);
        draft.head_branch = Some("feature".to_string());
        draft.manual_slot = Some(2);
        draft.gh_created_at = DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
            .ok()
            .map(|at| at.with_timezone(&Utc));
        let mut other_repo = found("bob/gadget", 77, PrState::Merged);
        other_repo.attached = true;
        other_repo.found = false;
        let mut arranged = found("ada/widget", 78, PrState::Open);
        arranged.attached = true;
        arranged.found = false;
        arranged.hidden = true;
        arranged.manual_slot = Some(0);
        let prefs = PrPrefs {
            sort_mode: crate::pr_list::PrSortMode::Manual,
            hide_created_before: None,
        };
        {
            let store = SessionStore::open(&db).unwrap();
            store.upsert_session(&test_session("s1", now, now)).unwrap();
            // A row a newer dux wrote, in a state this build does not know.
            store.run_sql_for_tests(
                "insert into session_pull_requests \
                 (session_id, host, owner_repo, pr_number, state, first_recorded_at) \
                 values ('s1', 'github.com', 'ada/widget', 90, 'QUEUED', \
                         '2026-01-01T00:00:00+00:00');",
            );
            store
                .replace_agent_prs(
                    "s1",
                    &[draft.clone(), other_repo.clone(), arranged.clone()],
                    &prefs,
                )
                .unwrap();
            // The same pull request spelled in another case is the same row.
            let mut refreshed = draft.clone();
            refreshed.owner_repo = "Ada/Widget".to_string();
            refreshed.title = "Renamed".to_string();
            store.upsert_agent_pr("s1", &refreshed).unwrap();
            // The sync finding a pull request it had no row for in memory
            // keeps what the user did with the stored one.
            store
                .upsert_agent_pr("s1", &found("ada/widget", 78, PrState::Open))
                .unwrap();
        }
        let store = SessionStore::open(&db).unwrap();
        let mut rows = store.load_agent_prs().unwrap().remove("s1").unwrap();
        rows.sort_by_key(|row| (row.owner_repo.to_ascii_lowercase(), row.number));
        assert_eq!(
            rows.len(),
            3,
            "two #77 from different repositories and #78: {rows:?}"
        );
        assert_eq!(rows[0].state, PrState::Draft);
        assert_eq!(rows[0].owner_repo, "Ada/Widget");
        assert_eq!(rows[0].title, "Renamed");
        assert_eq!(rows[0].head_branch.as_deref(), Some("feature"));
        assert_eq!(rows[0].manual_slot, Some(2));
        assert_eq!(rows[0].gh_created_at, draft.gh_created_at);
        assert_eq!(rows[1].number, 78);
        assert!(rows[1].found && rows[1].attached && rows[1].hidden);
        assert_eq!(rows[1].manual_slot, Some(0));
        assert_eq!(rows[2].state, PrState::Merged);
        assert!(rows[2].attached && !rows[2].found);
        assert_eq!(store.load_pr_prefs().unwrap().get("s1"), Some(&prefs));
        let unknown: i64 = store
            .conn
            .query_row(
                "select count(*) from session_pull_requests where pr_number = 90",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unknown, 1, "a row this build cannot read is left alone");
    }

    /// The database as an older dux left it: the new tables are not there yet
    /// and the one-pull-request tables hold `s1`'s two pull requests (one on a
    /// branch whose remote ref is gone, which only this import still knows)
    /// and a pin, and `s2`'s detach.
    fn pre_upgrade_database() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        let now = Utc::now();
        let store = SessionStore::open(&db).unwrap();
        store.upsert_session(&test_session("s1", now, now)).unwrap();
        store.upsert_session(&test_session("s2", now, now)).unwrap();
        store.run_sql_for_tests(
            "drop table session_pull_requests; drop table session_pr_prefs; \
             drop table session_branch_former_names; \
             insert into session_prs (session_id, pr_number, host, owner_repo, state, title, url) \
             values ('s1', 10, 'github.com', 'ada/widget', 'MERGED', 'Gone branch', 'u10'), \
                    ('s1', 12, 'github.com', 'ada/widget', 'OPEN', 'Current', 'u12'), \
                    ('s2', 5, 'github.com', 'ada/widget', 'OPEN', 'Detached', 'u5'); \
             insert into session_pr_overrides \
             (session_id, host, owner_repo, pr_number, state, title, url) \
             values ('s1', 'github.com', 'Ada/Widget', 12, 'OPEN', 'Pinned', 'u12'); \
             insert into session_pr_suppressions (session_id) values ('s2');",
        );
        drop(store);
        (tmp, db)
    }

    fn summary(store: &SessionStore, id: &str) -> Vec<(u64, bool, bool, bool)> {
        let mut rows: Vec<_> = store
            .load_agent_prs()
            .unwrap()
            .remove(id)
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.number, row.found, row.attached, row.hidden))
            .collect();
        rows.sort_unstable();
        rows
    }

    #[test]
    fn the_one_pull_request_tables_are_imported_once_and_left_as_they_were() {
        let (_tmp, db) = pre_upgrade_database();
        let store = SessionStore::open(&db).unwrap();
        // Both found rows, the pin merged into the one it names, and the
        // detached agent's rows hidden with its cutoff set.
        assert_eq!(
            summary(&store, "s1"),
            vec![(10, true, false, false), (12, true, true, false)]
        );
        assert_eq!(summary(&store, "s2"), vec![(5, true, false, true)]);
        let prefs = store.load_pr_prefs().unwrap();
        assert!(prefs.get("s2").unwrap().hide_created_before.is_some());
        assert!(!prefs.contains_key("s1"));
        let migrated = store.load_agent_prs().unwrap();
        let rows_before = summary(&store, "s1");

        // A second open is a no-op.
        drop(store);
        let store = SessionStore::open(&db).unwrap();
        assert_eq!(store.load_agent_prs().unwrap(), migrated);

        // Changes made here, then what an older dux would write after a
        // downgrade: reopening imports none of the latter.
        let mut rows = migrated.get("s1").unwrap().clone();
        rows.retain(|row| row.number == 12);
        store
            .replace_agent_prs("s1", &rows, &PrPrefs::default())
            .unwrap();
        store.run_sql_for_tests(
            "insert into session_prs (session_id, pr_number, owner_repo) \
             values ('s1', 99, 'ada/widget'); \
             delete from session_pr_suppressions;",
        );
        drop(store);
        let store = SessionStore::open(&db).unwrap();
        assert_eq!(summary(&store, "s1"), vec![(12, true, true, false)]);
        assert_ne!(summary(&store, "s1"), rows_before);
        assert_eq!(summary(&store, "s2"), vec![(5, true, false, true)]);
        let old_rows: i64 = store
            .conn
            .query_row("select count(*) from session_prs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(old_rows, 4, "the old table is left as it was written");

        // The rows table without the other two, as a partly applied schema
        // leaves it: opening creates them and imports nothing again.
        store.run_sql_for_tests(
            "drop table session_pr_prefs; drop table session_branch_former_names;",
        );
        drop(store);
        let store = SessionStore::open(&db).unwrap();
        assert!(store.load_pr_prefs().unwrap().is_empty());
        store.load_branch_history("s1").unwrap();
        assert_eq!(summary(&store, "s1"), vec![(12, true, true, false)]);
    }
}

/// What writing a pull-request row over a stored one keeps.
#[derive(Clone, Copy)]
enum PrRowWrite {
    /// The row becomes exactly what was written.
    Exact,
    /// What GitHub says is written; the user's flags and slot stay.
    Refresh,
}

/// Read one `agent_tabs` row. Shared by every tab query so the slot tab and an
/// extra tab can never be decoded differently.
fn read_agent_tab(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentTab> {
    let created_at: String = row.get(4)?;
    Ok(AgentTab {
        id: row.get(0)?,
        session_id: row.get(1)?,
        provider: ProviderKind::from_str(row.get::<_, String>(2)?.as_str()),
        sort_order: row.get(3)?,
        created_at: parse_time(&created_at).unwrap_or_else(Utc::now),
    })
}

/// See [`SessionStore::min_session_sort_order_overall`]. Parameterized over the
/// connection so the insert path can run inside `create_session`'s transaction.
fn min_session_sort_order_overall_in(conn: &Connection) -> Result<Option<i64>> {
    conn.query_row("select min(sort_order) from agent_sessions", [], |row| {
        row.get::<_, Option<i64>>(0)
    })
    .context("failed to compute the overall min session sort order")
}

/// Adds `column` to `table` if missing, answering `true` when this call added it;
/// a caller needing a one-time backfill branches on that.
fn ensure_column(conn: &Connection, table: &str, column: &str, sql_type: &str) -> Result<bool> {
    let mut stmt = conn.prepare(&format!("pragma table_info({table})"))?;
    let existing = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if existing.iter().any(|name| name == column) {
        return Ok(false);
    }
    match conn.execute(
        &format!("alter table {table} add column {column} {sql_type}"),
        [],
    ) {
        Ok(_) => Ok(true),
        // Tolerate a concurrent add: two connections can both pass the pragma check and
        // race the ALTER, so the loser's "duplicate column" means the column is present.
        Err(e) if is_duplicate_column_error(&e) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// True when `err` is SQLite's "duplicate column name", raised by an ALTER whose column
/// already exists (a concurrent connection added it first).
fn is_duplicate_column_error(err: &rusqlite::Error) -> bool {
    err.to_string().to_lowercase().contains("duplicate column")
}

/// The store's write transactions take the write lock when they begin.
#[cfg(test)]
mod immediate_transaction_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// What every store write transaction does: begin, read, then write. The
    /// `between` hook runs after the read and before the write, which is
    /// where another connection's commit lands in the race.
    fn read_then_write(
        conn: &Connection,
        begin: impl FnOnce(&Connection) -> rusqlite::Result<rusqlite::Transaction<'_>>,
        between: impl FnOnce(),
    ) -> rusqlite::Result<()> {
        let tx = begin(conn)?;
        let _rows: i64 = tx.query_row("select count(*) from t", [], |row| row.get(0))?;
        between();
        tx.execute("insert into t (who) values ('a')", [])?;
        tx.commit()
    }

    /// Two connections to one WAL database, the way the engine's store and
    /// the registry's writer thread share it.
    fn two_connections() -> (tempfile::TempDir, Connection, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let db = tmp.path().join("sessions.sqlite3");
        drop(SessionStore::open(&db).unwrap());
        let a = Connection::open(&db).unwrap();
        a.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        a.execute_batch("create table t (who text not null)")
            .unwrap();
        (tmp, a, db)
    }

    /// The bug, on purpose: a DEFERRED transaction reads, another connection
    /// commits, and the write is refused at once with `SQLITE_BUSY_SNAPSHOT`
    /// (517), however long the busy timeout.
    #[test]
    fn a_deferred_transaction_is_refused_when_another_connection_commits_in_between() {
        let (_tmp, a, db) = two_connections();
        let refused = read_then_write(
            &a,
            |conn| {
                rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Deferred)
            },
            || {
                let b = Connection::open(&db).unwrap();
                b.execute("insert into t (who) values ('b')", []).unwrap();
            },
        )
        .expect_err("the deferred write is refused");
        let rusqlite::Error::SqliteFailure(failure, _) = &refused else {
            panic!("not a SQLite failure: {refused}");
        };
        assert_eq!(
            failure.extended_code, 517,
            "SQLITE_BUSY_SNAPSHOT: {refused}"
        );
    }

    /// Set by the second connection's busy handler: it is waiting for the
    /// write lock.
    static B_IS_WAITING: AtomicBool = AtomicBool::new(false);

    fn b_busy(_attempt: i32) -> bool {
        B_IS_WAITING.store(true, Ordering::SeqCst);
        std::thread::yield_now();
        true
    }

    /// The fix: `immediate_tx` holds the write lock from its first statement,
    /// so the other connection's write waits (its busy handler is seen
    /// running) until this transaction commits, and both writes land, this
    /// one first.
    #[test]
    fn an_immediate_transaction_makes_the_other_writer_wait_and_both_succeed() {
        let (_tmp, a, db) = two_connections();
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let b = std::cell::RefCell::new(None);
        read_then_write(&a, immediate_tx, || {
            let db = db.clone();
            *b.borrow_mut() = Some(std::thread::spawn(move || {
                let b = Connection::open(&db).unwrap();
                b.busy_handler(Some(b_busy)).unwrap();
                started_tx.send(()).unwrap();
                b.execute("insert into t (who) values ('b')", [])
            }));
            started_rx.recv().unwrap();
            // The other writer is blocked on this transaction's lock, and
            // retrying, before this transaction writes.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !B_IS_WAITING.load(Ordering::SeqCst) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the other writer never had to wait"
                );
                std::thread::yield_now();
            }
        })
        .expect("the immediate transaction's write succeeds");
        let other = b.into_inner().unwrap().join().unwrap();
        assert_eq!(other.expect("the other writer succeeds once it may"), 1);
        let order: Vec<String> = a
            .prepare("select who from t order by rowid")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(order, vec!["a".to_string(), "b".to_string()]);
    }
}
