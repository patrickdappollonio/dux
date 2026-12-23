//! The records dux keeps for good of every worktree and agent, apart from its active state;
//! the only production file that names their tables, which `tests/records_guard.rs` holds.

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

use super::{SessionStore, immediate_tx};
use crate::model::AgentSession;

/// The states in which a worktree record names a worktree that is, or is about to
/// be, on disk; one such row per path.
const LIVE_STATES: &str = "('creating', 'present', 'removing')";

/// Where a worktree came from. It never changes once written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeOrigin {
    /// dux ran `git worktree add` for it.
    Created,
    /// The person made it and dux was pointed at it.
    Imported,
    /// dux cannot tell who made it.
    Unknown,
}

impl WorktreeOrigin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Imported => "imported",
            Self::Unknown => "unknown",
        }
    }
}

/// How a worktree record came to be written: seen as it happened, or rebuilt
/// from what the database held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeRecordedHow {
    /// When dux created it.
    AtCreate,
    /// When an agent was started in the person's worktree.
    AtImport,
    /// When dux removed a worktree it had no record of.
    AtRemoval,
    /// At a start, from an agent an older dux created.
    FoundAtStart,
    /// At the first open by a dux that keeps records, from a live agent.
    UpdateFromAgent,
    /// The same, from an agent adopted into a worktree that already existed.
    UpdateFromAdoptingAgent,
    /// The same, from a worktree removal that had not finished.
    UpdateFromPendingRemoval,
    /// The same, from a folder a removal left behind.
    UpdateFromLeftover,
}

impl WorktreeRecordedHow {
    fn as_str(self) -> &'static str {
        match self {
            Self::AtCreate => "at_create",
            Self::AtImport => "at_import",
            Self::AtRemoval => "at_removal",
            Self::FoundAtStart => "found_at_start",
            Self::UpdateFromAgent => "update_from_agent",
            Self::UpdateFromAdoptingAgent => "update_from_adopting_agent",
            Self::UpdateFromPendingRemoval => "update_from_pending_removal",
            Self::UpdateFromLeftover => "update_from_leftover",
        }
    }
}

/// What a worktree record says of its worktree now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeState {
    /// dux is about to run `git worktree add`.
    Creating,
    /// `git worktree add` failed: nothing was made.
    NotMade,
    /// On disk, as of dux's last look.
    Present,
    /// dux is removing it.
    Removing,
    /// dux removed it.
    Removed,
    /// It went from disk without dux removing it.
    Gone,
}

impl WorktreeState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Creating => "creating",
            Self::NotMade => "not_made",
            Self::Present => "present",
            Self::Removing => "removing",
            Self::Removed => "removed",
            Self::Gone => "gone",
        }
    }

    fn from_stored(text: &str) -> Option<Self> {
        Some(match text {
            "creating" => Self::Creating,
            "not_made" => Self::NotMade,
            "present" => Self::Present,
            "removing" => Self::Removing,
            "removed" => Self::Removed,
            "gone" => Self::Gone,
            _ => return None,
        })
    }
}

/// Why a worktree record's state last changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeStateReason {
    /// Its agent was deleted with it.
    AgentDelete,
    /// Its project was deleted with its worktrees.
    ProjectDelete,
    /// The worktree manager removed it.
    WorktreeManager,
    /// A create that failed took it back.
    CreateRollback,
    /// A factory reset removed it.
    FactoryReset,
    /// dux looked and found it missing.
    SeenMissing,
    /// dux recreated its working copy.
    Recreated,
    /// dux created another worktree at its path, so it was no longer there.
    PathReused,
}

impl WorktreeStateReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::AgentDelete => "agent_delete",
            Self::ProjectDelete => "project_delete",
            Self::WorktreeManager => "worktree_manager",
            Self::CreateRollback => "create_rollback",
            Self::FactoryReset => "factory_reset",
            Self::SeenMissing => "seen_missing",
            Self::Recreated => "recreated",
            Self::PathReused => "path_reused",
        }
    }
}

/// How the branch a worktree was made on came to be there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeBranchOrigin {
    /// dux created the branch.
    Created,
    /// The branch already existed and dux checked it out.
    Attached,
    /// The worktree was adopted with its branch.
    Adopted,
}

impl WorktreeBranchOrigin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Attached => "attached",
            Self::Adopted => "adopted",
        }
    }

    fn of(provenance: crate::model::BranchProvenance) -> Option<Self> {
        match provenance {
            crate::model::BranchProvenance::CreatedByDux => Some(Self::Created),
            crate::model::BranchProvenance::AttachedExisting => Some(Self::Attached),
            crate::model::BranchProvenance::Adopted => Some(Self::Adopted),
            crate::model::BranchProvenance::Unknown => None,
        }
    }
}

/// The row id of a worktree record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WorktreeRecordId(i64);

/// The project a worktree belongs to, copied onto its record because project
/// rows are deleted.
#[derive(Clone, Copy, Debug)]
pub struct RecordProject<'a> {
    /// The project's id.
    pub id: &'a str,
    /// Its name.
    pub name: Option<&'a str>,
    /// Its checkout's path.
    pub path: Option<&'a str>,
}

/// A worktree to record.
#[derive(Clone, Copy, Debug)]
pub struct NewWorktreeRecord<'a> {
    /// The project it belongs to.
    pub project: RecordProject<'a>,
    /// Its path, as git names it.
    pub path: &'a str,
    /// Its path relative to dux's worktrees folder, when it is inside it, so the
    /// record still matches after that folder moves.
    pub path_in_root: Option<&'a str>,
    /// The branch it was made on.
    pub branch: Option<&'a str>,
    /// How that branch came to be there.
    pub branch_origin: Option<WorktreeBranchOrigin>,
}

/// What a look at a recorded worktree's folder found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeLook {
    /// The folder is there.
    There,
    /// Nothing is at its path and git no longer lists it.
    Missing,
}

/// A worktree record whose state a start must settle by looking: a create or a
/// removal that did not say how it ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsettledWorktree {
    /// The record.
    pub id: WorktreeRecordId,
    /// The path it names.
    pub path: String,
    /// [`WorktreeState::Creating`] or [`WorktreeState::Removing`].
    pub state: WorktreeState,
}

/// A worktree the records say dux made: live, or removed with its folder left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuxMadeWorktree {
    /// Its path, as git named it.
    pub path: String,
    /// Its path relative to dux's worktrees folder, when it was inside it.
    pub path_in_root: Option<String>,
}

/// What became of a folder dux created for a standalone agent once its agent
/// was deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreatedFolderFate {
    /// dux deleted it with everything in it.
    Removed,
    /// Nothing was at its path when dux went to delete it.
    Missing,
    /// dux deleted part of it and kept the rest.
    PartlyRemoved,
    /// dux kept it.
    Kept,
}

impl CreatedFolderFate {
    fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Missing => "missing",
            Self::PartlyRemoved => "partly_removed",
            Self::Kept => "kept",
        }
    }
}

/// How an agent's record was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentDeletedHow {
    /// The agent was deleted on its own.
    AgentDelete,
    /// Its project was removed.
    ProjectRemoved,
    /// Its row went without its record being closed: an older dux deleted it.
    NotRecorded,
}

impl AgentDeletedHow {
    fn as_str(self) -> &'static str {
        match self {
            Self::AgentDelete => "agent_delete",
            Self::ProjectRemoved => "project_removed",
            Self::NotRecorded => "not_recorded",
        }
    }
}

/// Whether this open is the first by a dux that keeps records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecordsOpen {
    /// The record tables were created by this open.
    First,
    /// They were already there.
    Later,
}

/// Creates the record tables, their indexes and guards, and the view; answers
/// whether they were new.
pub(super) fn migrate(conn: &Connection) -> Result<RecordsOpen> {
    let tx = immediate_tx(conn).context("failed to start creating the record tables")?;
    let existed: bool = tx.query_row(
        "select exists(select 1 from sqlite_master \
         where type = 'table' and name = 'agent_records')",
        [],
        |row| row.get(0),
    )?;
    tx.execute_batch(
        r"
        create table if not exists worktree_records (
            id integer primary key autoincrement,
            origin text not null,
            recorded_how text not null,
            project_id text not null,
            project_name text,
            project_path text,
            path text not null,
            path_in_root text,
            branch_first text,
            branch_last text,
            branch_origin text,
            made_at text,
            first_known_at text not null,
            state text not null,
            state_changed_at text not null,
            state_reason text,
            folder_left_behind integer not null default 0,
            checked_at text,
            recreated_count integer not null default 0,
            dev integer,
            ino integer,
            birth_ns integer
        );
        create index if not exists idx_worktree_records_path on worktree_records(path);
        create unique index if not exists idx_worktree_records_live on worktree_records(path)
            where state in ('creating', 'present', 'removing');

        create table if not exists agent_records (
            seq integer primary key autoincrement,
            agent_id text not null,
            recorded_how text not null,
            names text not null default '[]',
            project_id text,
            project_name text,
            project_path text,
            provider_first text,
            provider_last text,
            providers_started text,
            workspace_kind text not null,
            worktree_id integer references worktree_records(id),
            directory text,
            folder_origin text,
            folder_fate text,
            created_at text,
            deleted_at text,
            deleted_how text,
            branches text,
            pull_requests text,
            tabs text
        );
        create index if not exists idx_agent_records_agent on agent_records(agent_id);
        create unique index if not exists idx_agent_records_live on agent_records(agent_id)
            where deleted_at is null;
        create index if not exists idx_agent_records_worktree on agent_records(worktree_id);

        create trigger if not exists worktree_records_are_kept before delete on worktree_records
            begin select raise(abort, 'dux keeps every worktree record'); end;
        create trigger if not exists agent_records_are_kept before delete on agent_records
            begin select raise(abort, 'dux keeps every agent record'); end;

        drop view if exists worktree_records_now;
        create view worktree_records_now as
        select w.*, case
            when w.state = 'removed' then 'removed_by_dux'
            when w.state = 'gone' then 'gone_from_disk'
            when w.state in ('creating', 'not_made', 'removing') then w.state
            when exists (select 1 from agent_records a
                         where a.worktree_id = w.id and a.deleted_at is null)
                then 'agent_works_in_it'
            else 'kept_no_agent' end as now
        from worktree_records w;
        ",
    )?;
    tx.commit().context("failed to commit the record tables")?;
    Ok(if existed {
        RecordsOpen::Later
    } else {
        RecordsOpen::First
    })
}

/// Writes the record of `session`, an agent being created, after closing any
/// live record under its id: a reused id is a new agent with a record of its own.
pub(super) fn record_created_agent(conn: &Connection, session: &AgentSession) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "update agent_records set deleted_at = ?2, deleted_how = ?3 \
         where agent_id = ?1 and deleted_at is null",
        params![session.id, now, AgentDeletedHow::NotRecorded.as_str()],
    )?;
    let worktree = session.workspace.project_worktree();
    let folder_origin = match &session.workspace {
        crate::model::AgentWorkspace::Folder(folder) => Some(folder.origin.as_str()),
        crate::model::AgentWorkspace::Managed(_) | crate::model::AgentWorkspace::External(_) => {
            None
        }
    };
    conn.execute(
        &format!(
            "insert into agent_records \
             (agent_id, recorded_how, names, project_id, project_name, project_path, \
              provider_first, workspace_kind, worktree_id, directory, folder_origin, created_at) \
             values (?1, 'at_create', json_array(?2), ?3, \
              (select name from projects where id = ?3), \
              coalesce(?4, (select path from projects where id = ?3)), ?5, ?6, \
              (select id from worktree_records where path = ?7 and state in {LIVE_STATES}), \
              ?8, ?9, ?10)"
        ),
        params![
            session.id,
            session.display_label(),
            worktree.map(|w| w.project_id),
            worktree.and_then(|w| w.project_path),
            session.provider.as_str(),
            session.workspace.kind().as_str(),
            worktree.map(|w| w.worktree_path),
            session.directory(),
            folder_origin,
            session.created_at.to_rfc3339(),
        ],
    )
    .with_context(|| format!("failed to record agent {}", session.id))?;
    Ok(())
}

/// Adds `name` to the names of `agent_id`'s live record when it differs from the last.
pub(super) fn follow_agent_name(conn: &Connection, agent_id: &str, name: &str) -> Result<()> {
    conn.execute(
        "update agent_records set names = json_insert(names, '$[#]', ?2) \
         where agent_id = ?1 and deleted_at is null and (names ->> '$[#-1]') is not ?2",
        params![agent_id, name],
    )
    .with_context(|| format!("failed to record the name of agent {agent_id}"))?;
    Ok(())
}

/// Closes the live record of `agent_id` with a copy of what its delete drops: its
/// branches, pull requests, tabs and their conversations, its providers, and whether
/// a folder dux created for it is being removed (a pending removal is written first)
/// or kept. Runs inside the delete's transaction, before its rows go.
pub(super) fn close_agent_record(
    conn: &Connection,
    agent_id: &str,
    how: AgentDeletedHow,
) -> Result<()> {
    conn.execute(
        r"
        update agent_records set
            deleted_at = ?2,
            deleted_how = ?3,
            provider_last = (select provider from agent_sessions where id = ?1),
            providers_started = (select started_providers from agent_sessions where id = ?1),
            folder_fate = case
                when exists (select 1 from pending_folder_removals where session_id = ?1)
                    then 'removing'
                when workspace_kind = 'folder' and folder_origin = 'created' then 'kept'
            end,
            branches = (
                select json_group_array(json_object(
                    'name', h.branch_name,
                    'born_here', h.born_here,
                    'identity_unix', h.identity_unix,
                    'identity_oid', h.identity_oid,
                    'tip_oid', h.tip_oid,
                    'first_seen_at', h.first_seen_at,
                    'former_names', json((
                        select json_group_array(json_object(
                            'name', f.former_name, 'renamed_at', f.renamed_at
                        ) order by f.renamed_at)
                        from session_branch_former_names f
                        where f.session_id = h.session_id and f.branch_name = h.branch_name
                    ))
                ) order by h.first_seen_at, h.branch_name)
                from session_branch_history h where h.session_id = ?1
            ),
            pull_requests = (
                select json_group_array(json_object(
                    'host', p.host,
                    'owner_repo', p.owner_repo,
                    'pr_number', p.pr_number,
                    'state', p.state,
                    'is_draft', p.is_draft,
                    'title', p.title,
                    'url', p.url,
                    'head_branch', p.head_branch,
                    'found', p.found,
                    'attached', p.attached,
                    'hidden', p.hidden,
                    'gh_created_at', p.gh_created_at,
                    'gh_updated_at', p.gh_updated_at,
                    'gh_closed_at', p.gh_closed_at,
                    'gh_merged_at', p.gh_merged_at,
                    'first_recorded_at', p.first_recorded_at,
                    'last_refreshed_at', p.last_refreshed_at
                ) order by p.first_recorded_at, p.owner_repo, p.pr_number)
                from session_pull_requests p where p.session_id = ?1
            ),
            tabs = (
                select json_group_array(json_object(
                    'id', t.id,
                    'provider', t.provider,
                    'sort_order', t.sort_order,
                    'created_at', t.created_at,
                    'conversations', json((
                        select json_group_array(json_object(
                            'provider', c.provider,
                            'cli', c.cli,
                            'conversation_id', c.conversation_id,
                            'updated_at', c.updated_at
                        ) order by c.provider)
                        from tab_conversations c where c.tab_id = t.id
                    ))
                ) order by t.sort_order, t.created_at, t.id)
                from agent_tabs t where t.session_id = ?1
            )
        where agent_id = ?1 and deleted_at is null
        ",
        params![agent_id, Utc::now().to_rfc3339(), how.as_str()],
    )
    .with_context(|| format!("failed to close the record of agent {agent_id}"))?;
    Ok(())
}

/// Records what became of the folder whose removal `agent_id`'s delete wrote down.
pub(super) fn settle_created_folder(
    conn: &Connection,
    agent_id: &str,
    fate: CreatedFolderFate,
) -> Result<()> {
    conn.execute(
        "update agent_records set folder_fate = ?2 where seq = \
         (select max(seq) from agent_records where agent_id = ?1 and folder_fate = 'removing')",
        params![agent_id, fate.as_str()],
    )
    .with_context(|| format!("failed to record the folder of agent {agent_id}"))?;
    Ok(())
}

/// Brings the records in line with the agents and removals the database holds, on
/// every open, in one transaction: it closes the record of an agent whose row went
/// without it, and writes one for each agent, pending removal and left-over folder
/// that has none. Writes nothing the second time.
pub(super) fn repair(conn: &Connection, open: RecordsOpen) -> Result<()> {
    let tx = immediate_tx(conn).context("failed to start mending the records")?;
    let vanished: Vec<String> = {
        let mut stmt = tx.prepare(
            "select agent_id from agent_records where deleted_at is null \
             and agent_id not in (select id from agent_sessions) order by seq",
        )?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for agent_id in vanished {
        close_agent_record(&tx, &agent_id, AgentDeletedHow::NotRecorded)?;
    }
    record_pending_worktree_removals(&tx)?;
    record_pending_folder_removals(&tx)?;
    record_leftover_folders(&tx)?;
    record_unrecorded_agents(&tx, open)?;
    tx.commit().context("failed to commit the mended records")?;
    Ok(())
}

/// The condition that a removal's agent has no row and no record at all.
const AGENT_UNKNOWN: &str = "session_id not in (select id from agent_sessions) \
     and not exists (select 1 from agent_records a where a.agent_id = session_id)";

/// A worktree removal whose agent has no record: an older dux deleted the agent.
fn record_pending_worktree_removals(conn: &Connection) -> Result<()> {
    let removals: Vec<[Option<String>; 9]> = {
        let mut stmt = conn.prepare(&format!(
            "select session_id, label, project_id, project_path, worktree_path, \
             initial_branch, branch_name, created_at, branch_provenance \
             from pending_worktree_removals where {AGENT_UNKNOWN} order by created_at"
        ))?;
        let rows = stmt.query_map([], |row| {
            let mut fields: [Option<String>; 9] = Default::default();
            for (at, field) in fields.iter_mut().enumerate() {
                *field = row.get(at)?;
            }
            Ok(fields)
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for [
        agent_id,
        label,
        project_id,
        project_path,
        path,
        first,
        last,
        deleted_at,
        provenance,
    ] in removals
    {
        let path = path.unwrap_or_default();
        let project_name = project_name_of(conn, project_id.as_deref())?;
        let new = NewWorktreeRecord {
            project: RecordProject {
                id: project_id.as_deref().unwrap_or_default(),
                name: project_name.as_deref(),
                path: project_path.as_deref(),
            },
            path: &path,
            path_in_root: None,
            branch: first.as_deref(),
            branch_origin: provenance
                .as_deref()
                .map(crate::model::BranchProvenance::from_str)
                .and_then(WorktreeBranchOrigin::of),
        };
        let worktree = if let Some(id) = live_worktree_at(conn, &path)? {
            id
        } else {
            let id = insert_worktree(
                conn,
                &new,
                WorktreeOrigin::Created,
                WorktreeRecordedHow::UpdateFromPendingRemoval,
                WorktreeState::Removing,
            )?;
            conn.execute(
                "update worktree_records set branch_last = ?2, state_reason = ?3 \
                 where id = ?1",
                params![id.0, last, WorktreeStateReason::AgentDelete.as_str()],
            )?;
            id
        };
        conn.execute(
            "insert into agent_records \
             (agent_id, recorded_how, names, project_id, project_name, project_path, \
              workspace_kind, worktree_id, directory, deleted_at, deleted_how) \
             values (?1, 'update_from_pending_removal', json_array(?2), ?3, ?4, ?5, \
              'managed', ?6, ?7, ?8, ?9)",
            params![
                agent_id,
                label,
                project_id,
                project_name,
                project_path,
                worktree.0,
                path,
                deleted_at,
                AgentDeletedHow::AgentDelete.as_str(),
            ],
        )?;
    }
    Ok(())
}

/// A removal of a folder dux created whose agent has no record.
fn record_pending_folder_removals(conn: &Connection) -> Result<()> {
    conn.execute(
        &format!(
            "insert into agent_records \
             (agent_id, recorded_how, names, workspace_kind, directory, folder_origin, \
              folder_fate, deleted_at, deleted_how) \
             select session_id, 'update_from_pending_folder_removal', json_array(label), \
              'folder', folder_path, 'created', 'removing', created_at, ?1 \
             from pending_folder_removals where {AGENT_UNKNOWN} order by created_at"
        ),
        params![AgentDeletedHow::AgentDelete.as_str()],
    )?;
    Ok(())
}

/// A folder a removal left behind with no record saying so; dux made it when the
/// row holds the branch provenance of an agent.
fn record_leftover_folders(conn: &Connection) -> Result<()> {
    conn.execute(
        "insert into worktree_records \
         (origin, recorded_how, project_id, project_name, project_path, path, \
          first_known_at, state, state_changed_at, folder_left_behind, dev, ino, birth_ns) \
         select case when l.branch_provenance is null then 'unknown' else 'created' end, \
          'update_from_leftover', l.project_id, p.name, p.path, l.path, ?1, 'removed', \
          l.created_at, 1, l.dev, l.ino, l.birth_ns \
         from leftover_worktree_folders l left join projects p on p.id = l.project_id \
         where not exists (select 1 from worktree_records w \
                           where w.path = l.path and w.folder_left_behind = 1) \
         order by l.created_at",
        params![Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

fn project_name_of(conn: &Connection, project_id: Option<&str>) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "select name from projects where id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// An agent row as the repair reads it.
struct StoredAgent {
    id: String,
    title: Option<String>,
    kind: crate::model::AgentWorkspaceKind,
    project_id: String,
    project_name: Option<String>,
    project_path: Option<String>,
    branch_first: String,
    branch_last: String,
    provenance: crate::model::BranchProvenance,
    directory: String,
    folder_origin: String,
    created_at: String,
    recorded: bool,
}

impl StoredAgent {
    fn name(&self) -> String {
        if let Some(title) = &self.title {
            return title.clone();
        }
        match self.kind {
            crate::model::AgentWorkspaceKind::Folder => {
                crate::git::standalone_agent_name_from_folder(std::path::Path::new(&self.directory))
            }
            crate::model::AgentWorkspaceKind::Managed
            | crate::model::AgentWorkspaceKind::External => self.branch_last.clone(),
        }
    }

    /// The worktree it runs in, as a record would describe it.
    fn worktree(
        &self,
        open: RecordsOpen,
    ) -> Option<(NewWorktreeRecord<'_>, WorktreeOrigin, WorktreeRecordedHow)> {
        let origin = match self.kind {
            crate::model::AgentWorkspaceKind::Managed => WorktreeOrigin::Created,
            crate::model::AgentWorkspaceKind::External => WorktreeOrigin::Imported,
            crate::model::AgentWorkspaceKind::Folder => return None,
        };
        if self.directory.trim().is_empty() {
            return None;
        }
        let how = match (open, origin, self.provenance) {
            (RecordsOpen::Later, _, _) => WorktreeRecordedHow::FoundAtStart,
            (
                RecordsOpen::First,
                WorktreeOrigin::Created,
                crate::model::BranchProvenance::Adopted,
            ) => WorktreeRecordedHow::UpdateFromAdoptingAgent,
            (RecordsOpen::First, _, _) => WorktreeRecordedHow::UpdateFromAgent,
        };
        let new = NewWorktreeRecord {
            project: RecordProject {
                id: &self.project_id,
                name: self.project_name.as_deref(),
                path: self.project_path.as_deref(),
            },
            path: &self.directory,
            path_in_root: None,
            branch: Some(&self.branch_first),
            branch_origin: match origin {
                WorktreeOrigin::Created => WorktreeBranchOrigin::of(self.provenance),
                WorktreeOrigin::Imported | WorktreeOrigin::Unknown => None,
            },
        };
        Some((new, origin, how))
    }
}

/// Every agent row: its worktree gets a record when it has no live one, and an
/// agent with no live record gets one, linked to that worktree.
fn record_unrecorded_agents(conn: &Connection, open: RecordsOpen) -> Result<()> {
    let agents: Vec<StoredAgent> = {
        let mut stmt = conn.prepare(
            "select s.id, s.title, s.workspace_kind, s.project_id, p.name, \
              coalesce(s.project_path, p.path), s.initial_branch, s.branch_name, \
              s.branch_provenance, \
              case s.workspace_kind when 'managed' then s.worktree_path else s.folder_path end, \
              s.folder_origin, s.created_at, \
              exists (select 1 from agent_records a \
                      where a.agent_id = s.id and a.deleted_at is null) \
             from agent_sessions s left join projects p on p.id = s.project_id \
             order by s.rowid",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StoredAgent {
                id: row.get(0)?,
                title: row.get(1)?,
                kind: crate::model::AgentWorkspaceKind::from_str(&row.get::<_, String>(2)?),
                project_id: row.get(3)?,
                project_name: row.get(4)?,
                project_path: row.get(5)?,
                branch_first: row.get(6)?,
                branch_last: row.get(7)?,
                provenance: crate::model::BranchProvenance::from_str(&row.get::<_, String>(8)?),
                directory: row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                folder_origin: row.get(10)?,
                created_at: row.get(11)?,
                recorded: row.get(12)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for agent in &agents {
        let worktree = match agent.worktree(open) {
            Some((new, origin, how)) => {
                let id = record_worktree_in(conn, &new, origin, how)?;
                conn.execute(
                    "update worktree_records set branch_last = ?2 \
                     where id = ?1 and branch_last is not ?2",
                    params![id.0, agent.branch_last],
                )?;
                Some(id)
            }
            None => None,
        };
        if agent.recorded {
            if let Some(worktree) = worktree {
                conn.execute(
                    "update agent_records set worktree_id = ?2 \
                     where agent_id = ?1 and deleted_at is null and worktree_id is null",
                    params![agent.id, worktree.0],
                )?;
            }
            continue;
        }
        let folder = agent.kind == crate::model::AgentWorkspaceKind::Folder;
        conn.execute(
            "insert into agent_records \
             (agent_id, recorded_how, names, project_id, project_name, project_path, \
              workspace_kind, worktree_id, directory, folder_origin, created_at) \
             values (?1, ?2, json_array(?3), ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                agent.id,
                match open {
                    RecordsOpen::First => "update_from_agent",
                    RecordsOpen::Later => "found_at_start",
                },
                agent.name(),
                (!folder).then_some(&agent.project_id),
                if folder {
                    None
                } else {
                    agent.project_name.as_ref()
                },
                if folder {
                    None
                } else {
                    agent.project_path.as_ref()
                },
                agent.kind.as_str(),
                worktree.map(|id| id.0),
                agent.directory,
                folder.then_some(&agent.folder_origin),
                agent.created_at,
            ],
        )?;
    }
    Ok(())
}

/// The live worktree record at `path`.
fn live_worktree_at(conn: &Connection, path: &str) -> Result<Option<WorktreeRecordId>> {
    Ok(conn
        .query_row(
            &format!("select id from worktree_records where path = ?1 and state in {LIVE_STATES}"),
            params![path],
            |row| row.get(0),
        )
        .optional()?
        .map(WorktreeRecordId))
}

/// Inserts a worktree record in `state`, answering its id.
fn insert_worktree(
    conn: &Connection,
    new: &NewWorktreeRecord<'_>,
    origin: WorktreeOrigin,
    how: WorktreeRecordedHow,
    state: WorktreeState,
) -> Result<WorktreeRecordId> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "insert into worktree_records \
         (origin, recorded_how, project_id, project_name, project_path, path, path_in_root, \
          branch_first, branch_last, branch_origin, first_known_at, state, state_changed_at) \
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9, ?10, ?11, ?10)",
        params![
            origin.as_str(),
            how.as_str(),
            new.project.id,
            new.project.name,
            new.project.path,
            new.path,
            new.path_in_root,
            new.branch,
            new.branch_origin.map(WorktreeBranchOrigin::as_str),
            now,
            state.as_str(),
        ],
    )
    .with_context(|| format!("failed to record the worktree at {}", new.path))?;
    Ok(WorktreeRecordId(conn.last_insert_rowid()))
}

/// [`SessionStore::record_worktree`] on `conn`, for a caller inside a transaction.
fn record_worktree_in(
    conn: &Connection,
    new: &NewWorktreeRecord<'_>,
    origin: WorktreeOrigin,
    how: WorktreeRecordedHow,
) -> Result<WorktreeRecordId> {
    if let Some(id) = live_worktree_at(conn, new.path)? {
        return Ok(id);
    }
    insert_worktree(conn, new, origin, how, WorktreeState::Present)
}

impl SessionStore {
    /// Records that dux is about to create the worktree `new` names, before git
    /// makes it: a live record already at that path is marked gone, since git
    /// makes a worktree only where none is.
    ///
    /// # Errors
    ///
    /// Fails when the write fails; nothing is written then, and the create must
    /// not make the worktree.
    pub fn claim_worktree_record(&self, new: &NewWorktreeRecord<'_>) -> Result<WorktreeRecordId> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a new worktree")?;
        tx.execute(
            &format!(
                "update worktree_records set state = 'gone', state_reason = ?2, \
                 state_changed_at = ?3 where path = ?1 and state in {LIVE_STATES}"
            ),
            params![
                new.path,
                WorktreeStateReason::PathReused.as_str(),
                Utc::now().to_rfc3339()
            ],
        )?;
        let id = insert_worktree(
            &tx,
            new,
            WorktreeOrigin::Created,
            WorktreeRecordedHow::AtCreate,
            WorktreeState::Creating,
        )?;
        tx.commit()
            .context("failed to commit the record of a new worktree")?;
        Ok(id)
    }

    /// Records that git made the worktree claimed as `id`, at `path` as git names
    /// it, with the folder's identity when it could be read.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_record_made(
        &self,
        id: WorktreeRecordId,
        path: &str,
        identity: Option<crate::leftover_folders::FolderIdentity>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        self.conn
            .execute(
                "update worktree_records set state = 'present', state_changed_at = ?3, \
                 made_at = ?3, path = ?2, dev = ?4, ino = ?5, birth_ns = ?6 \
                 where id = ?1 and state = 'creating'",
                params![
                    id.0,
                    path,
                    now,
                    identity.map(|i| i.dev.cast_signed()),
                    identity.map(|i| i.ino.cast_signed()),
                    identity.and_then(|i| i.birth_ns),
                ],
            )
            .context("failed to record that a worktree was made")?;
        Ok(())
    }

    /// Answers the live record of the worktree `new` names, writing one in
    /// state present when there is none: an agent adopted into, or started in,
    /// a worktree that is already there shares its one record.
    ///
    /// # Errors
    ///
    /// Fails when the read or the write fails.
    pub fn record_worktree(
        &self,
        new: &NewWorktreeRecord<'_>,
        origin: WorktreeOrigin,
        how: WorktreeRecordedHow,
    ) -> Result<WorktreeRecordId> {
        record_worktree_in(&self.conn, new, origin, how)
    }

    /// The live record at `path`.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn live_worktree_record_at(&self, path: &str) -> Result<Option<WorktreeRecordId>> {
        live_worktree_at(&self.conn, path)
    }

    /// Sets the state of record `id`, and why it changed.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn set_worktree_state(
        &self,
        id: WorktreeRecordId,
        state: WorktreeState,
        reason: Option<WorktreeStateReason>,
    ) -> Result<()> {
        self.conn
            .execute(
                "update worktree_records set state = ?2, state_reason = ?3, \
                 state_changed_at = ?4 where id = ?1",
                params![
                    id.0,
                    state.as_str(),
                    reason.map(WorktreeStateReason::as_str),
                    Utc::now().to_rfc3339()
                ],
            )
            .context("failed to record a worktree's state")?;
        Ok(())
    }

    /// Records that dux recreated the working copy of record `id`, which now has
    /// `identity`.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_record_recreated(
        &self,
        id: WorktreeRecordId,
        identity: Option<crate::leftover_folders::FolderIdentity>,
    ) -> Result<()> {
        self.conn
            .execute(
                "update worktree_records set state = 'present', state_reason = 'recreated', \
                 state_changed_at = ?2, recreated_count = recreated_count + 1, \
                 dev = ?3, ino = ?4, birth_ns = ?5 where id = ?1",
                params![
                    id.0,
                    Utc::now().to_rfc3339(),
                    identity.map(|i| i.dev.cast_signed()),
                    identity.map(|i| i.ino.cast_signed()),
                    identity.and_then(|i| i.birth_ns),
                ],
            )
            .context("failed to record a recreated worktree")?;
        Ok(())
    }

    /// Records that removing the worktree of record `id` left its folder behind.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_folder_left_behind(&self, id: WorktreeRecordId) -> Result<()> {
        self.conn
            .execute(
                "update worktree_records set folder_left_behind = 1 where id = ?1",
                params![id.0],
            )
            .context("failed to record a worktree folder left behind")?;
        Ok(())
    }

    /// Records that the folder left behind at `path` is no longer dux's to list.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_folder_no_longer_left_behind(&self, path: &str) -> Result<()> {
        self.conn
            .execute(
                "update worktree_records set folder_left_behind = 0 \
                 where path = ?1 and folder_left_behind = 1",
                params![path],
            )
            .context("failed to record that a left-behind worktree folder went")?;
        Ok(())
    }

    /// Records what a look at the folder of record `id` found: a present
    /// worktree found missing is gone, and a gone one found there is present.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn note_worktree_look(&self, id: WorktreeRecordId, look: WorktreeLook) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let (from, to, reason) = match look {
            WorktreeLook::There => ("gone", "present", None),
            WorktreeLook::Missing => (
                "present",
                "gone",
                Some(WorktreeStateReason::SeenMissing.as_str()),
            ),
        };
        let tx = immediate_tx(&self.conn).context("failed to start recording a look")?;
        tx.execute(
            "update worktree_records set checked_at = ?2 where id = ?1",
            params![id.0, now],
        )?;
        tx.execute(
            "update worktree_records set state = ?3, state_reason = ?4, state_changed_at = ?5 \
             where id = ?1 and state = ?2",
            params![id.0, from, to, reason, now],
        )?;
        tx.commit()
            .context("failed to commit what a look at a worktree found")?;
        Ok(())
    }

    /// Records that the worktree of record `id` is on `branch` now.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn follow_worktree_branch(&self, id: WorktreeRecordId, branch: &str) -> Result<()> {
        self.conn
            .execute(
                "update worktree_records set branch_last = ?2 \
                 where id = ?1 and branch_last is not ?2",
                params![id.0, branch],
            )
            .context("failed to record a worktree's branch")?;
        Ok(())
    }

    /// The records a create or a removal left without saying how it ended: every
    /// one still creating, and every one removing with no pending removal at its path.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn unsettled_worktree_records(&self) -> Result<Vec<UnsettledWorktree>> {
        let mut stmt = self.conn.prepare(
            "select id, path, state from worktree_records \
             where state = 'creating' \
                or (state = 'removing' and path not in \
                    (select worktree_path from pending_worktree_removals)) \
             order by id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, path, state) = row?;
            if let Some(state) = WorktreeState::from_stored(&state) {
                out.push(UnsettledWorktree {
                    id: WorktreeRecordId(id),
                    path,
                    state,
                });
            }
        }
        Ok(out)
    }

    /// Every worktree the records say dux created that is live or whose folder
    /// was left behind.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn dux_made_worktrees(&self) -> Result<Vec<DuxMadeWorktree>> {
        let mut stmt = self.conn.prepare(&format!(
            "select path, path_in_root from worktree_records \
             where origin = 'created' and (state in {LIVE_STATES} or folder_left_behind = 1) \
             order by id"
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok(DuxMadeWorktree {
                path: row.get(0)?,
                path_in_root: row.get(1)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

#[cfg(test)]
mod agent_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, SessionStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::open(&dir.path().join("sessions.sqlite3")).unwrap();
        (dir, store)
    }

    fn worktree<'a>(path: &'a str, project: &'a str) -> NewWorktreeRecord<'a> {
        NewWorktreeRecord {
            project: RecordProject {
                id: project,
                name: Some("widget"),
                path: Some("/code/widget"),
            },
            path,
            path_in_root: None,
            branch: Some("dux/otter"),
            branch_origin: Some(WorktreeBranchOrigin::Created),
        }
    }

    fn state_of(store: &SessionStore, id: WorktreeRecordId) -> (String, Option<String>) {
        store
            .conn
            .query_row(
                "select state, state_reason from worktree_records where id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    fn count(store: &SessionStore, sql: &str) -> i64 {
        store.conn.query_row(sql, [], |row| row.get(0)).unwrap()
    }

    #[test]
    fn neither_record_table_lets_a_row_be_deleted() {
        let (_dir, store) = store();
        store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .conn
            .execute(
                "insert into agent_records (agent_id, recorded_how, workspace_kind) \
                 values ('a1', 'at_create', 'managed')",
                [],
            )
            .unwrap();

        for table in ["worktree_records", "agent_records"] {
            let refused = store
                .conn
                .execute(&format!("delete from {table}"), [])
                .unwrap_err();
            assert!(refused.to_string().contains("dux keeps every"), "{refused}");
            assert_eq!(count(&store, &format!("select count(*) from {table}")), 1);
        }
    }

    #[test]
    fn opening_twice_keeps_the_records_and_adds_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.sqlite3");
        let store = SessionStore::open(&path).unwrap();
        store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        drop(store);

        let store = SessionStore::open(&path).unwrap();

        assert_eq!(count(&store, "select count(*) from worktree_records"), 1);
        assert_eq!(
            count(&store, "select count(*) from worktree_records_now"),
            1
        );
    }

    /// A claim is written before git makes the worktree: git's answer turns it
    /// into a worktree that is there or one never made, and a second claim at the
    /// same path ends the first record rather than sharing it.
    #[test]
    fn a_claim_becomes_made_or_not_made_and_a_new_claim_at_its_path_ends_it() {
        let (_dir, store) = store();
        let made = store
            .claim_worktree_record(&worktree("/w/a", "p1"))
            .unwrap();
        let failed = store
            .claim_worktree_record(&worktree("/w/b", "p1"))
            .unwrap();
        assert_eq!(state_of(&store, made).0, "creating");

        store
            .worktree_record_made(
                made,
                "/real/w/a",
                Some(crate::leftover_folders::FolderIdentity {
                    dev: 1,
                    ino: 2,
                    birth_ns: Some(3),
                }),
            )
            .unwrap();
        store
            .set_worktree_state(failed, WorktreeState::NotMade, None)
            .unwrap();

        assert_eq!(state_of(&store, made).0, "present");
        assert_eq!(state_of(&store, failed).0, "not_made");
        assert_eq!(
            store.live_worktree_record_at("/real/w/a").unwrap(),
            Some(made)
        );

        let again = store
            .claim_worktree_record(&worktree("/real/w/a", "p1"))
            .unwrap();
        assert_ne!(again, made);
        assert_eq!(
            state_of(&store, made),
            ("gone".to_string(), Some("path_reused".to_string()))
        );
        assert_eq!(
            store.live_worktree_record_at("/real/w/a").unwrap(),
            Some(again)
        );
    }

    /// Two agents in one worktree share its record; a worktree made later at a
    /// path whose record says removed gets a record of its own.
    #[test]
    fn a_live_record_is_shared_and_a_removed_one_is_not() {
        let (_dir, store) = store();
        let first = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Imported,
                WorktreeRecordedHow::AtImport,
            )
            .unwrap();
        let second = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Imported,
                WorktreeRecordedHow::AtImport,
            )
            .unwrap();
        assert_eq!(first, second);

        store
            .set_worktree_state(
                first,
                WorktreeState::Removed,
                Some(WorktreeStateReason::WorktreeManager),
            )
            .unwrap();
        let third = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Imported,
                WorktreeRecordedHow::AtImport,
            )
            .unwrap();

        assert_ne!(third, first);
        assert_eq!(count(&store, "select count(*) from worktree_records"), 2);
    }

    #[test]
    fn a_look_moves_a_worktree_between_present_and_gone_only() {
        let (_dir, store) = store();
        let id = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let removing = store
            .record_worktree(
                &worktree("/w/b", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .set_worktree_state(
                removing,
                WorktreeState::Removing,
                Some(WorktreeStateReason::AgentDelete),
            )
            .unwrap();

        store.note_worktree_look(id, WorktreeLook::Missing).unwrap();
        store
            .note_worktree_look(removing, WorktreeLook::Missing)
            .unwrap();
        assert_eq!(
            state_of(&store, id),
            ("gone".to_string(), Some("seen_missing".to_string()))
        );
        assert_eq!(state_of(&store, removing).0, "removing");

        store.note_worktree_look(id, WorktreeLook::There).unwrap();
        assert_eq!(state_of(&store, id).0, "present");
        assert_eq!(
            count(
                &store,
                "select count(*) from worktree_records where checked_at is not null"
            ),
            2
        );
    }

    #[test]
    fn a_start_settles_creates_and_removals_that_did_not_say_how_they_ended() {
        let (_dir, store) = store();
        let creating = store
            .claim_worktree_record(&worktree("/w/a", "p1"))
            .unwrap();
        let orphaned = store
            .record_worktree(
                &worktree("/w/b", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let pending = store
            .record_worktree(
                &worktree("/w/c", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        for id in [orphaned, pending] {
            store
                .set_worktree_state(id, WorktreeState::Removing, None)
                .unwrap();
        }
        store
            .conn
            .execute(
                "insert into pending_worktree_removals \
                 (session_id, label, project_id, project_path, worktree_path, source_branch, \
                  branch_name, initial_branch, branch_provenance, created_at) \
                 values ('s', 'l', 'p1', '/code/widget', '/w/c', 'main', 'b', 'b', 'created', 'x')",
                [],
            )
            .unwrap();

        let ids: Vec<_> = store
            .unsettled_worktree_records()
            .unwrap()
            .into_iter()
            .map(|row| (row.id, row.state))
            .collect();

        assert_eq!(
            ids,
            vec![
                (creating, WorktreeState::Creating),
                (orphaned, WorktreeState::Removing)
            ]
        );
    }

    /// What the maker decision reads: dux's own worktrees that are live or left
    /// their folder behind, never the person's, an unknown one or a removed one.
    #[test]
    fn dux_made_worktrees_are_its_live_ones_and_those_that_left_a_folder() {
        let (_dir, store) = store();
        let record = |path, origin| {
            store
                .record_worktree(&worktree(path, "p1"), origin, WorktreeRecordedHow::AtCreate)
                .unwrap()
        };
        record("/w/live", WorktreeOrigin::Created);
        record("/w/theirs", WorktreeOrigin::Imported);
        record("/w/unknown", WorktreeOrigin::Unknown);
        let removed = record("/w/removed", WorktreeOrigin::Created);
        let left = record("/w/left", WorktreeOrigin::Created);
        for id in [removed, left] {
            store
                .set_worktree_state(id, WorktreeState::Removed, None)
                .unwrap();
        }
        store.worktree_folder_left_behind(left).unwrap();
        let paths = |store: &SessionStore| -> Vec<String> {
            store
                .dux_made_worktrees()
                .unwrap()
                .into_iter()
                .map(|w| w.path)
                .collect()
        };
        assert_eq!(paths(&store), ["/w/live", "/w/left"]);

        store
            .worktree_folder_no_longer_left_behind("/w/left")
            .unwrap();
        assert_eq!(paths(&store), ["/w/live"]);
    }

    /// The owner's questions, asked of a database holding one of each kind of
    /// worktree: how many dux created and how many it was only pointed at, and
    /// how many of each are in each state now.
    #[test]
    fn the_count_queries_answer_on_a_mixed_database() {
        let (_dir, store) = store();
        let record = |path, origin| {
            store
                .record_worktree(&worktree(path, "p1"), origin, WorktreeRecordedHow::AtCreate)
                .unwrap()
        };
        let with_agent = record("/w/agent", WorktreeOrigin::Created);
        record("/w/kept", WorktreeOrigin::Created);
        let removed = record("/w/removed", WorktreeOrigin::Created);
        store
            .set_worktree_state(
                removed,
                WorktreeState::Removed,
                Some(WorktreeStateReason::AgentDelete),
            )
            .unwrap();
        let not_made = store
            .claim_worktree_record(&worktree("/w/failed", "p1"))
            .unwrap();
        store
            .set_worktree_state(not_made, WorktreeState::NotMade, None)
            .unwrap();
        let imported = record("/w/theirs", WorktreeOrigin::Imported);
        let gone = record("/w/gone", WorktreeOrigin::Imported);
        store
            .note_worktree_look(gone, WorktreeLook::Missing)
            .unwrap();
        for (agent, worktree, deleted) in [
            ("a1", with_agent, None),
            ("a2", imported, Some("2026-01-01T00:00:00Z")),
        ] {
            store
                .conn
                .execute(
                    "insert into agent_records \
                     (agent_id, recorded_how, workspace_kind, worktree_id, deleted_at) \
                     values (?1, 'at_create', 'managed', ?2, ?3)",
                    params![agent, worktree.0, deleted],
                )
                .unwrap();
        }
        let rows = |sql: &str| -> Vec<(String, Option<String>, i64)> {
            let mut stmt = store.conn.prepare(sql).unwrap();
            stmt.query_map([], |row| {
                Ok((row.get(0)?, row.get::<_, Option<String>>(1)?, row.get(2)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
        };

        assert_eq!(
            rows(
                "select origin, null, count(*) from worktree_records \
                 where state not in ('creating', 'not_made') group by origin order by origin"
            ),
            [
                ("created".to_string(), None, 3),
                ("imported".to_string(), None, 2)
            ]
        );
        assert_eq!(
            rows(
                "select origin, now, count(*) from worktree_records_now \
                 group by origin, now order by origin, now"
            ),
            [
                (
                    "created".to_string(),
                    Some("agent_works_in_it".to_string()),
                    1
                ),
                ("created".to_string(), Some("kept_no_agent".to_string()), 1),
                ("created".to_string(), Some("not_made".to_string()), 1),
                ("created".to_string(), Some("removed_by_dux".to_string()), 1),
                (
                    "imported".to_string(),
                    Some("gone_from_disk".to_string()),
                    1
                ),
                ("imported".to_string(), Some("kept_no_agent".to_string()), 1),
            ]
        );
    }
}
