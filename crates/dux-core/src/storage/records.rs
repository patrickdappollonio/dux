//! The records dux keeps for good of every worktree and agent, apart from its active state;
//! the only production file that names their tables, which `tests/records_guard.rs` holds.

use std::collections::HashMap;

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

use super::{SessionStore, immediate_tx};
use crate::model::AgentSession;

/// The states in which a worktree record names a worktree that is, or is about to
/// be, on disk; one present or removing row per path, and a claim beside it.
const LIVE_STATES: &str = "('creating', 'present', 'removing')";

/// Where a worktree came from.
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
    /// When an agent was adopted into a worktree dux had no record of.
    AtAdopt,
    /// When dux removed a worktree it had no record of.
    AtRemoval,
    /// When git listed it at the path of a create that cannot show it made it.
    FoundAtClaim,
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
            Self::AtAdopt => "at_adopt",
            Self::AtRemoval => "at_removal",
            Self::FoundAtClaim => "found_at_claim",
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
    /// It is no longer a worktree of its repository, and dux did not remove it: its folder
    /// went, or git lists it no more. A gone record names a worktree again only once dux
    /// recreates the working copy of one a look found with nothing at its path.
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
    /// A removal dux started ended with it still there.
    NotRemoved,
    /// A removal left its folder behind.
    LeftBehind,
    /// git lists it no more while its folder is still there.
    NoLongerAWorktree,
    /// A folder other than the one dux recorded is at its path now.
    Replaced,
    /// The folder dux recorded is at its path again, and git lists it, after a look found
    /// another there.
    Returned,
}

impl WorktreeStateReason {
    fn from_stored(text: &str) -> Option<Self> {
        Some(match text {
            "agent_delete" => Self::AgentDelete,
            "project_delete" => Self::ProjectDelete,
            "worktree_manager" => Self::WorktreeManager,
            "create_rollback" => Self::CreateRollback,
            "factory_reset" => Self::FactoryReset,
            "seen_missing" => Self::SeenMissing,
            "recreated" => Self::Recreated,
            "path_reused" => Self::PathReused,
            "not_removed" => Self::NotRemoved,
            "left_behind" => Self::LeftBehind,
            "no_longer_a_worktree" => Self::NoLongerAWorktree,
            "replaced" => Self::Replaced,
            "returned" => Self::Returned,
            _ => return None,
        })
    }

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
            Self::NotRemoved => "not_removed",
            Self::LeftBehind => "left_behind",
            Self::NoLongerAWorktree => "no_longer_a_worktree",
            Self::Replaced => "replaced",
            Self::Returned => "returned",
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

    /// The origin a branch with `provenance` has, `None` when it is unknown.
    pub(crate) fn of(provenance: crate::model::BranchProvenance) -> Option<Self> {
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

/// A worktree record as one removal marked it being removed: the settle of that removal
/// names it, and changes nothing once the record was marked again or settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemovalMark {
    /// The record.
    pub id: WorktreeRecordId,
    /// How many times the record had been marked being removed, this time included.
    removal: i64,
}

impl RemovalMark {
    /// The mark as a pending removal's row stores it: the record's id and the count.
    pub(super) fn stored(self) -> (i64, i64) {
        (self.id.0, self.removal)
    }

    /// The mark a pending removal's row stored.
    pub(super) fn from_stored(id: i64, removal: i64) -> Self {
        Self {
            id: WorktreeRecordId(id),
            removal,
        }
    }
}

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
    /// A folder is there, its identity not read.
    There,
    /// A folder with this identity is there, which a settle compares with the one recorded.
    Folder(crate::leftover_folders::FolderIdentity),
    /// Something that is not a folder is at its path: a file, or a link to one.
    NotAFolder,
    /// Nothing is at its path.
    Missing,
}

/// What git lists at the path of a create that cannot show it made its worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimLook {
    /// git lists a worktree there whose folder is there, at `path` as git names it, on
    /// `branch`, or detached.
    Listed {
        /// The worktree's path, as git names it.
        path: String,
        /// The branch git lists it on, `None` when it is detached.
        branch: Option<String>,
    },
    /// git lists no worktree there, or one whose folder is gone.
    NotListed,
}

/// A worktree record whose create or removal did not say how it ended, which a
/// start settles by looking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsettledWorktree {
    /// The record.
    pub id: WorktreeRecordId,
    /// The path it names.
    pub path: String,
    /// [`WorktreeState::Creating`] or [`WorktreeState::Removing`].
    pub state: WorktreeState,
    /// The mark of the removal that left it removing, which its settle names.
    pub removal: RemovalMark,
    /// The checkout of its project, whose git says whether a create made it.
    pub project_path: Option<String>,
    /// The branch a create asked git to check out there.
    pub branch: Option<String>,
}

/// A present worktree record a look holds against what git lists for its repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldRecord {
    /// The record.
    pub id: WorktreeRecordId,
    /// The path it names.
    pub path: String,
    /// Its place under dux's worktrees folder, when it is inside it.
    pub path_in_root: Option<String>,
    /// Its folder's identity when dux recorded it, `None` when dux did not read it.
    pub identity: Option<crate::leftover_folders::FolderIdentity>,
    /// The git common directory of the repository a look found it listed in, or its create
    /// made it in; `None` while neither has.
    repository: Option<crate::leftover_folders::FolderIdentity>,
    /// Whether a look found a folder other than the one recorded at its path, so the record
    /// is gone, replaced; a look holds it only to see the folder dux made come back.
    pub replaced: bool,
}

/// The live agents whose worktree record a look changed: found replaced by a folder dux cannot
/// confirm it made, or found back after that.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldVerdicts {
    /// The agents whose worktree a look found replaced.
    pub replaced: Vec<String>,
    /// The agents whose worktree a look found back.
    pub returned: Vec<String>,
}

impl HeldVerdicts {
    /// Whether the look changed no agent's worktree record.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.replaced.is_empty() && self.returned.is_empty()
    }
}

/// The worktree record an agent's record names, as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentWorktree {
    /// The record.
    pub id: WorktreeRecordId,
    /// Its state.
    pub state: WorktreeState,
    /// Why its state last changed, `None` when no reason was recorded.
    pub reason: Option<WorktreeStateReason>,
    /// Its folder's identity when dux recorded it, `None` when dux did not read it.
    pub identity: Option<crate::leftover_folders::FolderIdentity>,
    /// The path it names.
    pub path: String,
    /// Its place under dux's worktrees folder, when it is inside it.
    pub path_in_root: Option<String>,
    /// The branch dux last followed the worktree onto while the record was live.
    pub branch_last: Option<String>,
}

/// What a worktree record lets a recreate of its agent's working copy do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordRecreate {
    /// The record names the worktree dux made, or one a look found gone with nothing at its
    /// path: the recreate may put the working copy back on it.
    Allowed,
    /// A look found a folder at its path that dux cannot confirm it made: the recreate puts
    /// nothing there.
    Replaced,
    /// The record no longer names a worktree dux can put back.
    NotLive,
}

impl AgentWorktree {
    /// The branch dux last followed the worktree onto, while this record is live and names the
    /// worktree at `place` under dux's worktrees folder, or, when the record or the worktree is
    /// not inside it, at the real path `real`, as the other records' lookups compare; `None`
    /// otherwise.
    #[must_use]
    pub fn live_branch_at(&self, place: Option<&str>, real: &std::path::Path) -> Option<&str> {
        let here = match (self.path_in_root.as_deref(), place) {
            (Some(recorded), Some(asked)) => recorded == asked,
            _ => std::path::Path::new(&self.path) == real,
        };
        match self.state {
            WorktreeState::Creating | WorktreeState::Present | WorktreeState::Removing if here => {
                self.branch_last.as_deref()
            }
            WorktreeState::Creating
            | WorktreeState::Present
            | WorktreeState::Removing
            | WorktreeState::NotMade
            | WorktreeState::Removed
            | WorktreeState::Gone => None,
        }
    }

    /// What this record lets a recreate of its agent's working copy do.
    #[must_use]
    pub fn recreate(&self) -> RecordRecreate {
        match (self.state, self.reason) {
            (WorktreeState::Creating | WorktreeState::Present | WorktreeState::Removing, _)
            | (WorktreeState::Gone, Some(WorktreeStateReason::SeenMissing)) => {
                RecordRecreate::Allowed
            }
            (WorktreeState::Gone, Some(WorktreeStateReason::Replaced)) => RecordRecreate::Replaced,
            (WorktreeState::NotMade | WorktreeState::Removed | WorktreeState::Gone, _) => {
                RecordRecreate::NotLive
            }
        }
    }
}

/// What git's listing of a repository says of the worktree a [`HeldRecord`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitListing {
    /// git lists it.
    Listed,
    /// git lists a worktree at its path whose folder is not the one dux recorded.
    Replaced,
    /// git lists it no more, and nothing is at its path.
    Missing,
    /// git lists it no more, and its folder is still there.
    Unregistered,
    /// git lists it, and the folder at its path is the one dux recorded again, after a look
    /// found another there.
    Returned,
}

/// A worktree the records say dux made, present or being removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuxMadeWorktree {
    /// Its path, as git named it.
    pub path: String,
    /// Its path relative to dux's worktrees folder, when it was inside it.
    pub path_in_root: Option<String>,
    /// The project dux made it for.
    pub project_id: String,
    /// That project's name when the record was written.
    pub project_name: Option<String>,
    /// Its folder's identity when dux recorded it, `None` when dux did not read it.
    pub identity: Option<crate::leftover_folders::FolderIdentity>,
    /// Whether the record is gone: dux made a worktree there once, which is no longer there.
    pub gone: bool,
}

/// Whether git registers a worktree at a path whose folder is not there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registration {
    /// git still lists a worktree there.
    Registered,
    /// git lists none there.
    Unregistered,
    /// git could not be asked.
    Unknown,
}

/// What the live record at a worktree's path says to a removal of dux's own worktree there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordToRemove {
    /// No live record there says dux made or adopted the worktree: there is none, it is the
    /// person's, or dux wrote it only when a removal began.
    NotDuxs,
    /// dux made or adopted it, its folder's identity as recorded, `None` when dux did not read
    /// it.
    Duxs(Option<crate::leftover_folders::FolderIdentity>),
    /// dux made or adopted the worktree there last, and a look found a folder other than the
    /// one it made at its path since.
    Replaced,
}

/// dux's worktrees folder, which dux keeps beside its database: as the database's
/// folder spells it, as it resolves with a link at any level, itself included, and each
/// project folder in it that is a link, by where it leads.
#[derive(Clone, Debug, Default)]
pub(super) struct WorktreesRoot {
    /// The folder as the database's folder spells it, then as each link resolves it.
    roots: Vec<std::path::PathBuf>,
    /// Each project folder in it that is a link: where it leads, and its name.
    linked_projects: Vec<(std::path::PathBuf, String)>,
}

/// The worktrees folders read from disk in this run, by how they are spelled.
static READ_ROOTS: std::sync::Mutex<Option<HashMap<std::path::PathBuf, WorktreesRoot>>> =
    std::sync::Mutex::new(None);

/// The reads of a worktrees folder under way, by how it is spelled.
static ROOT_LOOKS: crate::folder_wait::Looks<std::path::PathBuf, WorktreesRoot> =
    crate::folder_wait::Looks::new();

/// Test builds only: each worktrees folder read from disk, once per read.
#[cfg(test)]
static ROOT_READS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// The worktrees folders whose slow read dux.log has said, so it says each once.
static SLOW_ROOTS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

/// dux's worktrees folder beside one database, as a connection to it uses it: the answer of
/// the one read of the folder per run once it came, whenever the connection was opened, and
/// until then the folder only as it is spelled.
#[derive(Clone, Debug, Default)]
pub(super) struct RootBeside {
    /// The folder as the database's folder spells it; `None` for a database with no folder.
    spelled: Option<std::path::PathBuf>,
}

impl RootBeside {
    /// The worktrees folder beside the database at `db_path`, whose read from disk, once per
    /// run on a thread of its own, the open that first asks waits a short while for; a read
    /// that does not answer in that while is said once in dux.log.
    pub(super) fn of(db_path: &std::path::Path) -> Self {
        let Some(folder) = db_path.parent() else {
            return Self::default();
        };
        let spelled = folder.join("worktrees");
        if read_roots()
            .as_ref()
            .is_some_and(|read| read.contains_key(&spelled))
        {
            return Self {
                spelled: Some(spelled),
            };
        }
        let look = ROOT_LOOKS.ask(&spelled, {
            let spelled = spelled.clone();
            move || read_root_once(&spelled)
        });
        match look.wait_within(crate::folder_wait::short_wait()) {
            crate::folder_wait::Late::Answered(_) => {}
            crate::folder_wait::Late::Waiting => say_slow_root(&spelled, RootRead::Late),
            crate::folder_wait::Late::Never => say_slow_root(&spelled, RootRead::Never),
        }
        Self {
            spelled: Some(spelled),
        }
    }

    /// The worktrees folder as the read found it, or only as it is spelled while the read
    /// has not answered. Never blocks.
    pub(super) fn now(&self) -> WorktreesRoot {
        let Some(spelled) = &self.spelled else {
            return WorktreesRoot::default();
        };
        if let Some(root) = read_roots().as_ref().and_then(|read| read.get(spelled)) {
            return root.clone();
        }
        WorktreesRoot {
            roots: vec![spelled.clone()],
            linked_projects: Vec::new(),
        }
    }
}

/// The worktrees folder spelled `spelled` as this run read it, read from disk only when no
/// read of it answered yet: a read that ended between a caller's check and its ask is not
/// made twice. Blocking.
fn read_root_once(spelled: &std::path::Path) -> WorktreesRoot {
    if let Some(root) = read_roots()
        .as_ref()
        .and_then(|read| read.get(spelled))
        .cloned()
    {
        return root;
    }
    let root = WorktreesRoot::read(spelled);
    read_roots()
        .get_or_insert_with(HashMap::new)
        .insert(spelled.to_path_buf(), root.clone());
    root
}

/// How the read of a worktrees folder stood when an open stopped waiting for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RootRead {
    /// It is still under way.
    Late,
    /// It ended without an answer; the next open asks again.
    Never,
}

/// Says in dux.log, once per run, that the read of the worktrees folder `spelled` has not
/// answered, so records match by its spelling alone until it, or a later open's read, does.
fn say_slow_root(spelled: &std::path::Path, read: RootRead) {
    let mut said = SLOW_ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if said.iter().any(|slow| slow == spelled) {
        return;
    }
    said.push(spelled.to_path_buf());
    crate::logger::warn(&match read {
        RootRead::Late => format!(
            "the worktrees folder {} did not answer in time, so dux matches its worktree \
             records by the folder as it is spelled until it does",
            spelled.display()
        ),
        RootRead::Never => format!(
            "dux could not read the worktrees folder {}, so it matches its worktree records by \
             the folder as it is spelled until a later open of the session database reads it",
            spelled.display()
        ),
    });
}

impl WorktreesRoot {
    /// The worktrees folder spelled `spelled`, as the disk resolves it. Blocking.
    fn read(spelled: &std::path::Path) -> Self {
        crate::folder_wait::reach_disk(spelled);
        #[cfg(test)]
        ROOT_READS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(spelled.to_path_buf());
        let resolved = [
            spelled
                .parent()
                .and_then(|folder| folder.canonicalize().ok())
                .map(|real| real.join("worktrees")),
            spelled.canonicalize().ok(),
        ];
        let mut roots = vec![spelled.to_path_buf()];
        for real in resolved.into_iter().flatten() {
            if !roots.contains(&real) {
                roots.push(real);
            }
        }
        let linked_projects = std::fs::read_dir(spelled)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .filter_map(|entry| {
                let target = entry.path().canonicalize().ok()?;
                Some((target, entry.file_name().to_str()?.to_string()))
            })
            .collect();
        Self {
            roots,
            linked_projects,
        }
    }

    /// Where `path` lies under the worktrees folder, when it is inside it: under the folder
    /// itself, or under a project folder in it that is a link, named as the link is.
    fn place_of(&self, path: &str) -> Option<String> {
        let path = std::path::Path::new(path);
        let place = self
            .roots
            .iter()
            .find_map(|root| {
                path.strip_prefix(root)
                    .ok()
                    .map(std::path::Path::to_path_buf)
            })
            .or_else(|| {
                self.linked_projects.iter().find_map(|(target, name)| {
                    Some(std::path::Path::new(name).join(path.strip_prefix(target).ok()?))
                })
            })?;
        let place = place.to_str()?;
        (!place.is_empty()).then(|| place.to_string())
    }
}

/// The worktrees folders read in this run, locked.
fn read_roots() -> std::sync::MutexGuard<'static, Option<HashMap<std::path::PathBuf, WorktreesRoot>>>
{
    READ_ROOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    /// dux cannot tell: its agent was deleted, or its removal ended, with nothing recorded.
    Unknown,
}

impl CreatedFolderFate {
    fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Missing => "missing",
            Self::PartlyRemoved => "partly_removed",
            Self::Kept => "kept",
            Self::Unknown => "unknown",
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

/// Whether a repair is the first by a dux that keeps records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecordsOpen {
    /// No repair has committed in this database: what it adds is rebuilt at the update.
    First,
    /// One has: what it adds was found at a start.
    Later,
}

/// The `app_state` key the first repair writes with the rows it rebuilds, so the
/// label on each row is decided in the transaction that writes it.
const RECORDS_REBUILT_KEY: &str = "records_rebuilt";

/// The record tables, their indexes and the guards that refuse a delete.
const TABLES: &str = r"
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
        removals integer not null default 0,
        dev integer,
        ino integer,
        birth_ns integer,
        repo_dev integer,
        repo_ino integer,
        repo_birth_ns integer
    );
    create index if not exists idx_worktree_records_path on worktree_records(path);
    create unique index if not exists idx_worktree_records_live on worktree_records(path)
        where state in ('present', 'removing');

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
        branch_renamed_to text,
        pull_requests text,
        pull_request_prefs text,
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
";

/// The view of each worktree record's state now, written as SQLite stores it, so an
/// open compares it with what the database holds.
const VIEW: &str = "CREATE VIEW worktree_records_now AS select w.*, case
    when w.state = 'removed' then 'removed_by_dux'
    when w.state = 'gone' then 'gone_from_disk'
    when w.state in ('creating', 'not_made', 'removing') then w.state
    when exists (select 1 from agent_records a where a.worktree_id = w.id and a.deleted_at is null)
        then 'agent_works_in_it'
    else 'kept_no_agent' end as now
from worktree_records w";

/// Every object [`TABLES`] creates.
const TABLE_OBJECTS: [&str; 9] = [
    "worktree_records",
    "idx_worktree_records_path",
    "idx_worktree_records_live",
    "agent_records",
    "idx_agent_records_agent",
    "idx_agent_records_live",
    "idx_agent_records_worktree",
    "worktree_records_are_kept",
    "agent_records_are_kept",
];

/// Creates the record tables, their indexes and guards, and the view, writing
/// nothing when the database already holds them as they are here.
pub(super) fn migrate(conn: &Connection) -> Result<()> {
    if schema_is_current(conn)? {
        return Ok(());
    }
    let tx = immediate_tx(conn).context("failed to start creating the record tables")?;
    tx.execute_batch(TABLES)?;
    if stored_view(&tx)?.as_deref() != Some(VIEW) {
        tx.execute_batch("drop view if exists worktree_records_now")?;
        tx.execute_batch(VIEW)?;
    }
    tx.commit().context("failed to commit the record tables")?;
    Ok(())
}

fn schema_is_current(conn: &Connection) -> Result<bool> {
    for name in TABLE_OBJECTS {
        let held: bool = conn.query_row(
            "select exists(select 1 from sqlite_master where name = ?1)",
            params![name],
            |row| row.get(0),
        )?;
        if !held {
            return Ok(false);
        }
    }
    Ok(stored_view(conn)?.as_deref() == Some(VIEW))
}

fn stored_view(conn: &Connection) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "select sql from sqlite_master where type = 'view' and name = 'worktree_records_now'",
            [],
            |row| row.get(0),
        )
        .optional()?)
}

/// Runs `write` in a savepoint on `conn`: a failure is undone, written to dux.log
/// with `what`, and goes no further, so recordkeeping never stops what dux does.
///
/// # Errors
///
/// Fails when the failure ended the transaction `conn` was in, or could not be undone;
/// the caller must stop, since its own writes are gone or would commit one by one.
pub(super) fn keep_going(
    conn: &Connection,
    what: &str,
    write: impl FnOnce(&Connection) -> Result<()>,
) -> Result<()> {
    let in_transaction = !conn.is_autocommit();
    let Err(failure) = in_savepoint(conn, write) else {
        return Ok(());
    };
    match failure {
        Failure::Undone(err) if !(in_transaction && conn.is_autocommit()) => {
            crate::logger::warn(&format!(
                "could not {what}; dux went on without it: {err:#}"
            ));
            Ok(())
        }
        Failure::Undone(err) | Failure::NotUndone(err) => Err(err.context(format!(
            "could not {what}, and the write it was part of ended"
        ))),
    }
}

/// How a write in a savepoint failed.
enum Failure {
    /// Rolled back to the savepoint.
    Undone(anyhow::Error),
    /// The rollback to the savepoint failed too.
    NotUndone(anyhow::Error),
}

fn in_savepoint(
    conn: &Connection,
    write: impl FnOnce(&Connection) -> Result<()>,
) -> Result<(), Failure> {
    conn.execute_batch("savepoint records")
        .map_err(|err| Failure::Undone(err.into()))?;
    let err = match write(conn) {
        Ok(()) => match conn.execute_batch("release records") {
            Ok(()) => return Ok(()),
            Err(err) => anyhow::Error::from(err),
        },
        Err(err) => err,
    };
    match conn.execute_batch("rollback to records; release records") {
        Ok(()) => Err(Failure::Undone(err)),
        Err(undo) => Err(Failure::NotUndone(
            err.context(format!("and it could not be undone: {undo}")),
        )),
    }
}

/// Writes the record of `session`, linked to its worktree's live record, after closing any
/// live record under its id: a reused id is a new agent with a record of its own.
pub(super) fn record_created_agent(
    conn: &Connection,
    root: &WorktreesRoot,
    session: &AgentSession,
) -> Result<()> {
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "update agent_records set deleted_at = ?2, deleted_how = ?3 \
         where agent_id = ?1 and deleted_at is null",
        params![session.id, now, AgentDeletedHow::NotRecorded.as_str()],
    )?;
    let worktree = session.workspace.project_worktree();
    let worktree_id = match worktree {
        Some(worktree) if !worktree.worktree_path.trim().is_empty() => {
            Some(worktree_of_new_agent(conn, root, session, worktree)?)
        }
        _ => None,
    };
    let folder_origin = match &session.workspace {
        crate::model::AgentWorkspace::Folder(folder) => Some(folder.origin.as_str()),
        crate::model::AgentWorkspace::Managed(_) | crate::model::AgentWorkspace::External(_) => {
            None
        }
    };
    conn.execute(
        "insert into agent_records \
         (agent_id, recorded_how, names, project_id, project_name, project_path, \
          provider_first, workspace_kind, worktree_id, directory, folder_origin, created_at) \
         values (?1, 'at_create', json_array(?2), ?3, \
          (select name from projects where id = ?3), \
          coalesce(?4, (select path from projects where id = ?3)), ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            session.id,
            session.display_label(),
            worktree.map(|w| w.project_id),
            worktree.and_then(|w| w.project_path),
            session.provider.as_str(),
            session.workspace.kind().as_str(),
            worktree_id.map(|id| id.0),
            session.directory(),
            folder_origin,
            session.created_at.to_rfc3339(),
        ],
    )
    .with_context(|| format!("failed to record agent {}", session.id))?;
    Ok(())
}

/// The live record of a new agent's worktree, written when there is none: dux cannot say it
/// made a worktree it adopted, and an external one is the person's. A claim left creating
/// where a created agent runs is the record of the worktree its create made; no other
/// agent takes a claim.
fn worktree_of_new_agent(
    conn: &Connection,
    root: &WorktreesRoot,
    session: &AgentSession,
    worktree: crate::model::ProjectWorktree<'_>,
) -> Result<WorktreeRecordId> {
    let claimed = match &session.workspace {
        crate::model::AgentWorkspace::Managed(managed) => match managed.branch_provenance {
            crate::model::BranchProvenance::Adopted => None,
            crate::model::BranchProvenance::CreatedByDux
            | crate::model::BranchProvenance::AttachedExisting
            | crate::model::BranchProvenance::Unknown => {
                claimed_worktree_at(conn, root, worktree.worktree_path)?
            }
        },
        crate::model::AgentWorkspace::External(_) | crate::model::AgentWorkspace::Folder(_) => None,
    };
    if let Some(id) = claimed {
        worktree_record_made_in(conn, root, id, worktree.worktree_path, None, None)?;
        return Ok(id);
    }
    if let Some(id) = live_worktree_at(conn, root, worktree.worktree_path)? {
        // A record of dux's at the person's worktree stays: only a look that read the folder
        // there as another one ends it.
        return Ok(id);
    }
    let (origin, how, branch_origin) = match &session.workspace {
        crate::model::AgentWorkspace::Managed(managed) => match managed.branch_provenance {
            crate::model::BranchProvenance::Adopted => (
                WorktreeOrigin::Unknown,
                WorktreeRecordedHow::AtAdopt,
                Some(WorktreeBranchOrigin::Adopted),
            ),
            provenance => (
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
                WorktreeBranchOrigin::of(provenance),
            ),
        },
        crate::model::AgentWorkspace::External(_) | crate::model::AgentWorkspace::Folder(_) => (
            WorktreeOrigin::Imported,
            WorktreeRecordedHow::AtImport,
            None,
        ),
    };
    let project_name = project_name_of(conn, Some(worktree.project_id))?;
    let project_path = match worktree.project_path {
        Some(path) => Some(path.to_string()),
        None => project_path_of(conn, worktree.project_id)?,
    };
    let new = NewWorktreeRecord {
        project: RecordProject {
            id: worktree.project_id,
            name: project_name.as_deref(),
            path: project_path.as_deref(),
        },
        path: worktree.worktree_path,
        path_in_root: None,
        branch: Some(worktree.branch_name),
        branch_origin,
    };
    insert_worktree(conn, root, &new, origin, how, WorktreeState::Present)
}

/// Adds `title` to the names of `agent_id`'s live record when it differs from the last; no
/// title adds nothing, since the branch or folder it is shown under is recorded elsewhere.
pub(super) fn follow_agent_name(
    conn: &Connection,
    agent_id: &str,
    title: Option<&str>,
) -> Result<()> {
    let Some(title) = title else {
        return Ok(());
    };
    conn.execute(
        "update agent_records set names = json_insert(names, '$[#]', ?2) \
         where agent_id = ?1 and deleted_at is null and (names ->> '$[#-1]') is not ?2",
        params![agent_id, title],
    )
    .with_context(|| format!("failed to record the name of agent {agent_id}"))?;
    Ok(())
}

/// Adds `session`'s title to its record's names, and its branch to its worktree's record as the
/// last, each when it differs from the last.
pub(super) fn follow_agent(conn: &Connection, session: &AgentSession) -> Result<()> {
    follow_agent_name(conn, &session.id, session.title.as_deref())?;
    let Some(worktree) = session.workspace.project_worktree() else {
        return Ok(());
    };
    if worktree.branch_name.is_empty() {
        return Ok(());
    }
    conn.execute(
        &format!(
            "update worktree_records set branch_last = ?2 where id = (select worktree_id \
             from agent_records where agent_id = ?1 and deleted_at is null) \
             and branch_last is not ?2 and state in {LIVE_STATES}"
        ),
        params![session.id, worktree.branch_name],
    )
    .with_context(|| format!("failed to record the branch of agent {}", session.id))?;
    Ok(())
}

/// Closes the live record of `agent_id` with a copy of what its delete drops; callers run
/// it in the delete's transaction after writing any pending folder removal, before the rows go.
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
                when workspace_kind = 'folder' and folder_origin = 'created'
                    then case ?3 when 'agent_delete' then 'kept' else 'unknown' end
            end,
            branch_renamed_to = (
                select branch_name from session_minted_branch_renames where session_id = ?1
            ),
            pull_request_prefs = (
                select json_object('sort_mode', sort_mode,
                                   'hide_created_before', hide_created_before)
                from session_pr_prefs where session_id = ?1
            ),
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

/// Closes the record of each agent whose row went without it, and records each agent,
/// pending removal and left-over folder that has none; a second run writes nothing.
pub(super) fn repair(conn: &Connection, root: &WorktreesRoot) -> Result<()> {
    let tx = immediate_tx(conn).context("failed to start mending the records")?;
    let open = if tx
        .query_row(
            "select 1 from app_state where key = ?1",
            params![RECORDS_REBUILT_KEY],
            |_| Ok(()),
        )
        .optional()?
        .is_some()
    {
        RecordsOpen::Later
    } else {
        RecordsOpen::First
    };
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
    tx.execute(
        "update agent_records set folder_fate = ?1 where folder_fate = 'removing' \
         and agent_id not in (select session_id from pending_folder_removals)",
        params![CreatedFolderFate::Unknown.as_str()],
    )?;
    record_pending_worktree_removals(&tx, root)?;
    record_pending_folder_removals(&tx)?;
    record_leftover_folders(&tx, root)?;
    record_unrecorded_agents(&tx, root, open)?;
    record_places(&tx, root)?;
    if open == RecordsOpen::First {
        tx.execute(
            "insert or ignore into app_state (key, value) values (?1, '1')",
            params![RECORDS_REBUILT_KEY],
        )?;
    }
    tx.commit().context("failed to commit the mended records")?;
    Ok(())
}

/// The condition that a removal's agent has no row and no record at all.
const AGENT_UNKNOWN: &str = "session_id not in (select id from agent_sessions) \
     and not exists (select 1 from agent_records a where a.agent_id = session_id)";

/// A worktree removal whose agent has no record: an older dux deleted the agent.
fn record_pending_worktree_removals(conn: &Connection, root: &WorktreesRoot) -> Result<()> {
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
        let worktree = if let Some(id) = live_worktree_at(conn, root, &path)? {
            id
        } else {
            let id = insert_worktree(
                conn,
                root,
                &new,
                WorktreeOrigin::Created,
                WorktreeRecordedHow::UpdateFromPendingRemoval,
                WorktreeState::Removing,
            )?;
            conn.execute(
                "update worktree_records set branch_last = ?2 where id = ?1",
                params![id.0, last],
            )?;
            let (record, removal) =
                mark_removing_in(conn, id, WorktreeStateReason::AgentDelete)?.stored();
            conn.execute(
                "update pending_worktree_removals set worktree_record = ?2, \
                 worktree_record_removal = ?3 where session_id = ?1",
                params![agent_id, record, removal],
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
fn record_leftover_folders(conn: &Connection, root: &WorktreesRoot) -> Result<()> {
    let leftovers: Vec<String> = {
        let mut stmt =
            conn.prepare("select path from leftover_worktree_folders order by created_at")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for path in leftovers {
        let recorded: bool = conn.query_row(
            &format!(
                "select exists(select 1 from worktree_records \
                 where {AT_PATH} and folder_left_behind = 1)"
            ),
            params![path, root.place_of(&path)],
            |row| row.get(0),
        )?;
        if recorded {
            continue;
        }
        conn.execute(
            "insert into worktree_records \
             (origin, recorded_how, project_id, project_name, project_path, path, \
              first_known_at, state, state_changed_at, folder_left_behind, dev, ino, birth_ns) \
             select case when l.branch_provenance is null then 'unknown' else 'created' end, \
              'update_from_leftover', l.project_id, p.name, p.path, l.path, ?2, 'removed', \
              l.created_at, 1, l.dev, l.ino, l.birth_ns \
             from leftover_worktree_folders l left join projects p on p.id = l.project_id \
             where l.path = ?1",
            params![path, Utc::now().to_rfc3339()],
        )?;
    }
    Ok(())
}

/// Fills the place under the worktrees folder of each record inside it that has none.
fn record_places(conn: &Connection, root: &WorktreesRoot) -> Result<()> {
    let unplaced: Vec<(i64, String)> = {
        let mut stmt =
            conn.prepare("select id, path from worktree_records where path_in_root is null")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (id, path) in unplaced {
        if let Some(place) = root.place_of(&path) {
            conn.execute(
                "update worktree_records set path_in_root = ?2 where id = ?1",
                params![id, place],
            )?;
        }
    }
    Ok(())
}

fn project_path_of(conn: &Connection, project_id: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "select path from projects where id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?)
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
    /// Whether it has a live record.
    recorded: bool,
    /// The worktree record its live record names, in whatever state.
    recorded_worktree: Option<WorktreeRecordId>,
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
fn record_unrecorded_agents(
    conn: &Connection,
    root: &WorktreesRoot,
    open: RecordsOpen,
) -> Result<()> {
    let agents: Vec<StoredAgent> = {
        let mut stmt = conn.prepare(
            "select s.id, s.title, s.workspace_kind, s.project_id, p.name, \
              coalesce(s.project_path, p.path), s.initial_branch, s.branch_name, \
              s.branch_provenance, \
              case s.workspace_kind when 'managed' then s.worktree_path else s.folder_path end, \
              s.folder_origin, s.created_at, \
              exists (select 1 from agent_records a \
                      where a.agent_id = s.id and a.deleted_at is null), \
              (select a.worktree_id from agent_records a \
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
                recorded_worktree: row.get::<_, Option<i64>>(13)?.map(WorktreeRecordId),
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for agent in &agents {
        if let Some(id) = agent.recorded_worktree {
            follow_worktree_branch_in(conn, id, &agent.branch_last)?;
            continue;
        }
        let worktree = match agent.worktree(open) {
            Some((new, origin, how)) => {
                let id = record_worktree_in(conn, root, &new, origin, how)?;
                follow_worktree_branch_in(conn, id, &agent.branch_last)?;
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

/// The live worktree record at `path`: the one present or being removed, else the newest claim.
fn live_worktree_at(
    conn: &Connection,
    root: &WorktreesRoot,
    path: &str,
) -> Result<Option<WorktreeRecordId>> {
    Ok(conn
        .query_row(
            &format!(
                "select id from worktree_records where {AT_PATH} and state in {LIVE_STATES} \
                 order by state = 'creating', id desc limit 1"
            ),
            params![path, root.place_of(path)],
            |row| row.get(0),
        )
        .optional()?
        .map(WorktreeRecordId))
}

/// Inserts a worktree record in `state`, answering its id.
fn insert_worktree(
    conn: &Connection,
    root: &WorktreesRoot,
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
            new.path_in_root
                .map(str::to_string)
                .or_else(|| root.place_of(new.path)),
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
pub(super) fn record_worktree_in(
    conn: &Connection,
    root: &WorktreesRoot,
    new: &NewWorktreeRecord<'_>,
    origin: WorktreeOrigin,
    how: WorktreeRecordedHow,
) -> Result<WorktreeRecordId> {
    if let Some(id) = live_worktree_at(conn, root, new.path)? {
        return Ok(id);
    }
    insert_worktree(conn, root, new, origin, how, WorktreeState::Present)
}

/// Ends every live record at `path` but `keep`: git makes a worktree only where
/// none is, so whatever a record said was there is not, and another create's claim
/// there made nothing dux can show.
fn end_live_records_at(
    conn: &Connection,
    root: &WorktreesRoot,
    path: &str,
    keep: WorktreeRecordId,
) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set \
             state = case state when 'creating' then 'not_made' else 'gone' end, \
             state_reason = ?4, state_changed_at = ?5 \
             where {AT_PATH} and id <> ?3 and state in {LIVE_STATES}"
        ),
        params![
            path,
            root.place_of(path),
            keep.0,
            WorktreeStateReason::PathReused.as_str(),
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

/// [`SessionStore::claim_worktree_record`] on `conn`, for a caller inside a transaction.
pub(super) fn claim_worktree_record_in(
    conn: &Connection,
    root: &WorktreesRoot,
    new: &NewWorktreeRecord<'_>,
) -> Result<WorktreeRecordId> {
    insert_worktree(
        conn,
        root,
        new,
        WorktreeOrigin::Created,
        WorktreeRecordedHow::AtCreate,
        WorktreeState::Creating,
    )
}

/// [`SessionStore::worktree_record_made`] on `conn`, for a caller inside a transaction.
pub(super) fn worktree_record_made_in(
    conn: &Connection,
    root: &WorktreesRoot,
    id: WorktreeRecordId,
    path: &str,
    identity: Option<crate::leftover_folders::FolderIdentity>,
    repository: Option<crate::leftover_folders::FolderIdentity>,
) -> Result<()> {
    let claimed: Option<String> = conn
        .query_row(
            "select path from worktree_records where id = ?1 and state = 'creating'",
            params![id.0],
            |row| row.get(0),
        )
        .optional()?;
    let Some(claimed) = claimed else {
        return Ok(());
    };
    end_live_records_at(conn, root, &claimed, id)?;
    end_live_records_at(conn, root, path, id)?;
    conn.execute(
        "update worktree_records set state = 'present', state_changed_at = ?3, made_at = ?3, \
         checked_at = ?3, path = ?2, dev = ?4, ino = ?5, birth_ns = ?6, \
         repo_dev = ?7, repo_ino = ?8, repo_birth_ns = ?9 \
         where id = ?1 and state = 'creating'",
        params![
            id.0,
            path,
            Utc::now().to_rfc3339(),
            identity.map(|i| i.dev.cast_signed()),
            identity.map(|i| i.ino.cast_signed()),
            identity.and_then(|i| i.birth_ns),
            repository.map(|i| i.dev.cast_signed()),
            repository.map(|i| i.ino.cast_signed()),
            repository.and_then(|i| i.birth_ns),
        ],
    )
    .context("failed to record that a worktree was made")?;
    Ok(())
}

/// The record a create claimed for the worktree at `path`, still creating because
/// the write that git made it failed: claimed at `path`, or at the place `path`
/// has under the worktrees folder when the claim spelled it otherwise.
fn claimed_worktree_at(
    conn: &Connection,
    root: &WorktreesRoot,
    path: &str,
) -> Result<Option<WorktreeRecordId>> {
    Ok(conn
        .query_row(
            &format!(
                "select id from worktree_records where state = 'creating' and {AT_PATH} \
                 order by id desc limit 1"
            ),
            params![path, root.place_of(path)],
            |row| row.get(0),
        )
        .optional()?
        .map(WorktreeRecordId))
}

/// [`SessionStore::settle_claimed_worktree`] on `conn`, for a caller inside a transaction.
pub(super) fn settle_claim_in(
    conn: &Connection,
    root: &WorktreesRoot,
    id: WorktreeRecordId,
    look: &ClaimLook,
) -> Result<()> {
    let claimed: Option<String> = conn
        .query_row(
            "select path from worktree_records where id = ?1 and state = 'creating'",
            params![id.0],
            |row| row.get(0),
        )
        .optional()?;
    let Some(claimed) = claimed else {
        return Ok(());
    };
    set_state_by_look(conn, id, WorktreeState::NotMade, None)
        .context("failed to settle a claimed worktree's record")?;
    let ClaimLook::Listed { path, branch } = look else {
        return Ok(());
    };
    if held_by_another(conn, root, id, &claimed)? || held_by_another(conn, root, id, path)? {
        return Ok(());
    }
    conn.execute(
        "insert into worktree_records \
         (origin, recorded_how, project_id, project_name, project_path, path, path_in_root, \
          branch_first, branch_last, first_known_at, state, state_changed_at, checked_at) \
         select ?2, ?3, project_id, project_name, project_path, ?4, ?5, ?6, ?6, ?7, ?8, ?7, ?7 \
         from worktree_records where id = ?1",
        params![
            id.0,
            WorktreeOrigin::Unknown.as_str(),
            WorktreeRecordedHow::FoundAtClaim.as_str(),
            path,
            root.place_of(path),
            branch,
            Utc::now().to_rfc3339(),
            WorktreeState::Present.as_str(),
        ],
    )
    .with_context(|| format!("failed to record the worktree git lists at {path}"))?;
    Ok(())
}

/// Whether a live record other than `id` names the worktree at `path`, a claim of a
/// create that began later included: a worktree git lists there may be that record's.
fn held_by_another(
    conn: &Connection,
    root: &WorktreesRoot,
    id: WorktreeRecordId,
    path: &str,
) -> Result<bool> {
    Ok(conn.query_row(
        &format!(
            "select exists(select 1 from worktree_records where {AT_PATH} and id <> ?3 \
             and state in {LIVE_STATES})"
        ),
        params![path, root.place_of(path), id.0],
        |row| row.get(0),
    )?)
}

/// Sets the state of record `id` and why, as a look found it.
fn set_state_by_look(
    conn: &Connection,
    id: WorktreeRecordId,
    state: WorktreeState,
    reason: Option<WorktreeStateReason>,
) -> Result<()> {
    conn.execute(
        "update worktree_records set state = ?2, state_reason = ?3, \
         state_changed_at = ?4, checked_at = ?4 where id = ?1",
        params![
            id.0,
            state.as_str(),
            reason.map(WorktreeStateReason::as_str),
            Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

impl WorktreeLook {
    fn is_there(self) -> bool {
        match self {
            Self::There | Self::Folder(_) | Self::NotAFolder => true,
            Self::Missing => false,
        }
    }

    /// Whether the look found something other than the folder recorded as `recorded`.
    fn found_another(self, recorded: Option<crate::leftover_folders::FolderIdentity>) -> bool {
        match self {
            Self::Folder(now) => recorded.is_some_and(|recorded| !recorded.is(&now)),
            Self::NotAFolder => true,
            Self::There | Self::Missing => false,
        }
    }
}

/// The folder identity record `id` holds, `None` when it holds none.
fn recorded_identity(
    conn: &Connection,
    id: WorktreeRecordId,
) -> Result<Option<crate::leftover_folders::FolderIdentity>> {
    Ok(conn
        .query_row(
            "select dev, ino, birth_ns from worktree_records where id = ?1",
            params![id.0],
            |row| identity_in(row, 0),
        )
        .optional()?
        .flatten())
}

/// The `set` clause that settles a removing record, `?2` being whether a look found
/// its folder there: a folder still there kept it, unless the removal left only a
/// folder git no longer counts as a worktree.
const SETTLE_REMOVAL: &str = "\
     state = case when ?2 and folder_left_behind = 0 then 'present' else 'removed' end, \
     state_reason = case when ?2 and folder_left_behind = 0 then 'not_removed' \
                         else state_reason end, \
     state_changed_at = ?3, checked_at = ?3";

/// The one condition that a record names the worktree at `?1`: by that path as written, or
/// by its place under the worktrees folder, `?2` (see [`WorktreesRoot::place_of`]), which
/// every spelling of a worktree there shares.
const AT_PATH: &str = "(path = ?1 or path_in_root = ?2)";

/// The folder identity stored in the three columns from `first` of `row`: device, inode and
/// birth time; `None` when none was stored.
fn identity_in(
    row: &rusqlite::Row<'_>,
    first: usize,
) -> rusqlite::Result<Option<crate::leftover_folders::FolderIdentity>> {
    let dev: Option<i64> = row.get(first)?;
    let ino: Option<i64> = row.get(first + 1)?;
    let birth_ns: Option<i64> = row.get(first + 2)?;
    Ok(dev
        .zip(ino)
        .map(|(dev, ino)| crate::leftover_folders::FolderIdentity {
            dev: dev.cast_unsigned(),
            ino: ino.cast_unsigned(),
            birth_ns,
        }))
}

/// Settles the record `mark` names by what a look found once its removal ended, while it
/// is still removing as that removal marked it; callers run it in the transaction that
/// forgets the removal, when there is one.
pub(super) fn settle_removal_in(
    conn: &Connection,
    mark: RemovalMark,
    look: WorktreeLook,
) -> Result<()> {
    if look.found_another(recorded_identity(conn, mark.id)?) {
        conn.execute(
            "update worktree_records set state = 'gone', state_reason = ?3, \
             state_changed_at = ?4, checked_at = ?4 \
             where id = ?1 and state = 'removing' and removals = ?2",
            params![
                mark.id.0,
                mark.removal,
                WorktreeStateReason::Replaced.as_str(),
                Utc::now().to_rfc3339()
            ],
        )
        .context("failed to settle the record of a replaced worktree")?;
        return Ok(());
    }
    conn.execute(
        &format!(
            "update worktree_records set {SETTLE_REMOVAL} \
             where id = ?1 and state = 'removing' and removals = ?4"
        ),
        params![
            mark.id.0,
            look.is_there(),
            Utc::now().to_rfc3339(),
            mark.removal
        ],
    )
    .context("failed to settle the record of a removed worktree")?;
    Ok(())
}

/// Settles the record `mark` names, while it is still removing as that removal marked it, for
/// a removal that found nothing at its path and removed nothing: present while git registers
/// a worktree there, as `registration` says, or could not be asked, else gone, seen missing.
pub(super) fn settle_folder_gone_in(
    conn: &Connection,
    mark: RemovalMark,
    registration: Registration,
) -> Result<()> {
    let (state, reason) = folder_gone_state(registration);
    conn.execute(
        "update worktree_records set state = ?3, state_reason = ?4, state_changed_at = ?5, \
         checked_at = ?5 where id = ?1 and state = 'removing' and removals = ?2",
        params![
            mark.id.0,
            mark.removal,
            state.as_str(),
            reason.as_str(),
            Utc::now().to_rfc3339()
        ],
    )
    .context("failed to settle the record of a worktree whose folder is gone")?;
    Ok(())
}

/// The state and reason of a worktree record whose removal found nothing at its path and
/// removed nothing, as git's `registration` there says: present while git registers it or
/// could not be asked, never removed by dux; gone, seen missing, otherwise.
fn folder_gone_state(registration: Registration) -> (WorktreeState, WorktreeStateReason) {
    match registration {
        Registration::Registered | Registration::Unknown => {
            (WorktreeState::Present, WorktreeStateReason::NotRemoved)
        }
        Registration::Unregistered => (WorktreeState::Gone, WorktreeStateReason::SeenMissing),
    }
}

/// [`SessionStore::worktree_record_rolled_back`] on `conn`, for a caller inside a transaction.
pub(super) fn worktree_record_rolled_back_in(
    conn: &Connection,
    root: &WorktreesRoot,
    id: WorktreeRecordId,
    look: WorktreeLook,
    folder_gone: Option<Registration>,
) -> Result<()> {
    let found = conn
        .query_row(
            "select path, state, folder_left_behind from worktree_records \
             where id = ?1 and state in ('creating', 'present', 'removing')",
            params![id.0],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((path, state, left_behind)) = found else {
        return Ok(());
    };
    if let Some(registration) = folder_gone {
        let (state, reason) = folder_gone_state(registration);
        return set_state_by_look(conn, id, state, Some(reason));
    }
    if look.is_there() && !left_behind {
        if state == WorktreeState::Creating.as_str() {
            worktree_record_made_in(conn, root, id, &path, None, None)?;
        }
        conn.execute(
            "update worktree_records set checked_at = ?2 where id = ?1",
            params![id.0, Utc::now().to_rfc3339()],
        )?;
    } else {
        set_state_by_look(
            conn,
            id,
            WorktreeState::Removed,
            Some(WorktreeStateReason::CreateRollback),
        )?;
    }
    Ok(())
}

/// [`SessionStore::set_worktree_state`] on `conn`, for a caller inside a transaction.
pub(super) fn set_worktree_state_in(
    conn: &Connection,
    id: WorktreeRecordId,
    state: WorktreeState,
    reason: Option<WorktreeStateReason>,
) -> Result<()> {
    conn.execute(
        "update worktree_records set state = ?2, state_reason = ?3, state_changed_at = ?4, \
         removals = removals + (?2 = 'removing') where id = ?1",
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

/// Marks record `id` being removed, for `reason`, answering the mark this removal's
/// settle names.
fn mark_removing_in(
    conn: &Connection,
    id: WorktreeRecordId,
    reason: WorktreeStateReason,
) -> Result<RemovalMark> {
    set_worktree_state_in(conn, id, WorktreeState::Removing, Some(reason))?;
    let removal = conn.query_row(
        "select removals from worktree_records where id = ?1",
        params![id.0],
        |row| row.get(0),
    )?;
    Ok(RemovalMark { id, removal })
}

/// [`SessionStore::worktree_record_recreated`] on `conn`, for a caller inside a transaction.
pub(super) fn worktree_record_recreated_in(
    conn: &Connection,
    id: WorktreeRecordId,
    identity: Option<crate::leftover_folders::FolderIdentity>,
) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set \
             state = case state when 'removing' then state else 'present' end, \
             state_reason = case state when 'removing' then state_reason else 'recreated' end, \
             state_changed_at = case state when 'removing' then state_changed_at else ?2 end, \
             checked_at = ?2, recreated_count = recreated_count + 1, \
             dev = ?3, ino = ?4, birth_ns = ?5 \
             where id = ?1 and (state in ('present', 'removing') \
                    or (state = 'gone' and state_reason = 'seen_missing')) \
             and not exists (select 1 from worktree_records o \
             where (o.path = worktree_records.path \
                    or o.path_in_root = worktree_records.path_in_root) \
             and o.id <> ?1 and o.state in {LIVE_STATES})"
        ),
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

/// Marks the record present or being removed at `path` being removed, for `reason`, answering
/// its settle's mark; with none, a claim still creating there is settled never made and the
/// worktree gets a record of unknown origin. Run in the removal's transaction, before git.
pub(super) fn worktree_removing_in(
    conn: &Connection,
    root: &WorktreesRoot,
    new: &NewWorktreeRecord<'_>,
    reason: WorktreeStateReason,
) -> Result<RemovalMark> {
    let place = root.place_of(new.path);
    let found = conn
        .query_row(
            &format!(
                "select id from worktree_records where {AT_PATH} \
                 and state in ('present', 'removing') order by id desc limit 1"
            ),
            params![new.path, place],
            |row| row.get(0),
        )
        .optional()?
        .map(WorktreeRecordId);
    let id = if let Some(id) = found {
        id
    } else {
        conn.execute(
            &format!(
                "update worktree_records set state = ?3, state_reason = null, \
                     state_changed_at = ?4, checked_at = ?4 where {AT_PATH} and state = 'creating'"
            ),
            params![
                new.path,
                place,
                WorktreeState::NotMade.as_str(),
                Utc::now().to_rfc3339()
            ],
        )?;
        insert_worktree(
            conn,
            root,
            new,
            WorktreeOrigin::Unknown,
            WorktreeRecordedHow::AtRemoval,
            WorktreeState::Removing,
        )?
    };
    mark_removing_in(conn, id, reason)
}

/// [`SessionStore::worktree_folder_left_behind`] on `conn`, for a caller inside a
/// transaction. A record being removed stays so for its removal's settle, which ends it
/// removed; a present one is marked being removed because its folder was left, which a
/// start ends. A claim still creating there is left as it is.
pub(super) fn worktree_folder_left_behind_in(
    conn: &Connection,
    root: &WorktreesRoot,
    path: &str,
) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set folder_left_behind = 1, checked_at = ?3, \
             state = case state when 'present' then 'removing' else state end, \
             state_reason = case state when 'present' then ?4 else state_reason end, \
             state_changed_at = case state when 'present' then ?3 else state_changed_at end, \
             removals = removals + (state = 'present') \
             where {AT_PATH} and state in ('present', 'removing')"
        ),
        params![
            path,
            root.place_of(path),
            Utc::now().to_rfc3339(),
            WorktreeStateReason::LeftBehind.as_str(),
        ],
    )
    .context("failed to record a worktree folder left behind")?;
    Ok(())
}

/// [`SessionStore::worktree_folder_no_longer_left_behind`] on `conn`, for a caller
/// inside a transaction.
pub(super) fn worktree_folder_no_longer_left_behind_in(
    conn: &Connection,
    root: &WorktreesRoot,
    path: &str,
) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set folder_left_behind = 0 \
             where {AT_PATH} and folder_left_behind = 1"
        ),
        params![path, root.place_of(path)],
    )
    .context("failed to record that a left-behind worktree folder went")?;
    Ok(())
}

/// Marks each live worktree at or inside `path` removed by a factory reset.
fn removed_by_reset_in(conn: &Connection, root: &WorktreesRoot, path: &str) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set state = 'removed', state_reason = ?3, \
             state_changed_at = ?4, checked_at = ?4 where state in {LIVE_STATES} \
             and ({AT_PATH} or substr(path, 1, length(?1) + 1) = ?1 || '/' \
                  or substr(path_in_root, 1, length(?2) + 1) = ?2 || '/')"
        ),
        params![
            path,
            root.place_of(path),
            WorktreeStateReason::FactoryReset.as_str(),
            Utc::now().to_rfc3339(),
        ],
    )
    .context("failed to record what a factory reset removed")?;
    Ok(())
}

/// [`SessionStore::note_worktree_gone`] on `conn`, for a caller inside a transaction.
pub(super) fn note_worktree_gone_in(
    conn: &Connection,
    id: WorktreeRecordId,
    reason: WorktreeStateReason,
) -> Result<()> {
    conn.execute(
        "update worktree_records set state = 'gone', state_reason = ?2, state_changed_at = ?3, \
         checked_at = ?3 where id = ?1 and state = 'present'",
        params![id.0, reason.as_str(), Utc::now().to_rfc3339()],
    )
    .context("failed to record what a look at a worktree found")?;
    Ok(())
}

/// [`SessionStore::note_worktree_replaced`] on `conn`, for a caller inside a transaction.
pub(super) fn note_worktree_replaced_in(
    conn: &Connection,
    id: WorktreeRecordId,
    compared: Option<crate::leftover_folders::FolderIdentity>,
) -> Result<bool> {
    let changed = conn
        .execute(
            "update worktree_records set state = 'gone', state_reason = ?2, state_changed_at = ?3, \
         checked_at = ?3 where id = ?1 and state = 'present' \
         and dev is ?4 and ino is ?5 and birth_ns is ?6",
            params![
                id.0,
                WorktreeStateReason::Replaced.as_str(),
                Utc::now().to_rfc3339(),
                compared.map(|i| i.dev.cast_signed()),
                compared.map(|i| i.ino.cast_signed()),
                compared.and_then(|i| i.birth_ns),
            ],
        )
        .context("failed to record that a look found another folder at a worktree")?;
    Ok(changed > 0)
}

/// The condition, on the record aliased `record`, that no live record holds its path or its
/// place under the worktrees folder.
fn no_live_record_at_its_place(record: &str) -> String {
    format!(
        "not exists (select 1 from worktree_records live where live.state in {LIVE_STATES} \
         and (live.path = {record}.path or (live.path_in_root is not null \
         and live.path_in_root = {record}.path_in_root)))"
    )
}

/// [`SessionStore::note_worktree_returned`] on `conn`, for a caller inside a transaction;
/// whether the record changed.
pub(super) fn note_worktree_returned_in(
    conn: &Connection,
    id: WorktreeRecordId,
    compared: crate::leftover_folders::FolderIdentity,
) -> Result<bool> {
    let changed = conn
        .execute(
            &format!(
                "update worktree_records set state = 'present', state_reason = ?2, \
                 state_changed_at = ?3, checked_at = ?3 where id = ?1 and state = 'gone' \
                 and state_reason = ?4 and dev is ?5 and ino is ?6 and birth_ns is ?7 and {}",
                no_live_record_at_its_place("worktree_records")
            ),
            params![
                id.0,
                WorktreeStateReason::Returned.as_str(),
                Utc::now().to_rfc3339(),
                WorktreeStateReason::Replaced.as_str(),
                compared.dev.cast_signed(),
                compared.ino.cast_signed(),
                compared.birth_ns,
            ],
        )
        .context("failed to record that the folder dux made is back at a worktree")?;
    Ok(changed > 0)
}

/// The live agents whose record names worktree record `id`.
fn live_agents_of_in(conn: &Connection, id: WorktreeRecordId) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "select agent_id from agent_records where worktree_id = ?1 and deleted_at is null \
         order by seq",
    )?;
    let agents = stmt
        .query_map(params![id.0], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(agents)
}

/// [`SessionStore::follow_worktree_branch`] on `conn`, for a caller inside a transaction.
pub(super) fn follow_worktree_branch_in(
    conn: &Connection,
    id: WorktreeRecordId,
    branch: &str,
) -> Result<()> {
    conn.execute(
        &format!(
            "update worktree_records set branch_last = ?2 \
             where id = ?1 and branch_last is not ?2 and state in {LIVE_STATES}"
        ),
        params![id.0, branch],
    )
    .context("failed to record a worktree's branch")?;
    Ok(())
}

/// The pending worktree removals, as a record is matched against them: by the record each
/// marked, by its worktree's path, and by that path's place under the worktrees folder.
struct PendingRemovals {
    ids: Vec<i64>,
    paths: Vec<String>,
    places: Vec<String>,
}

impl PendingRemovals {
    fn read(conn: &Connection, root: &WorktreesRoot) -> Result<Self> {
        let mut stmt =
            conn.prepare("select worktree_path, worktree_record from pending_worktree_removals")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
        })?;
        let (paths, ids): (Vec<String>, Vec<Option<i64>>) = rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        Ok(Self {
            places: paths
                .iter()
                .filter_map(|path| root.place_of(path))
                .collect(),
            ids: ids.into_iter().flatten().collect(),
            paths,
        })
    }

    /// Whether a pending removal names the record `id` of the worktree at `path`, placed at
    /// `place` under the worktrees folder.
    fn cover(&self, id: i64, path: &str, place: Option<&str>) -> bool {
        self.ids.contains(&id)
            || self.paths.iter().any(|pending| pending == path)
            || place.is_some_and(|place| self.places.iter().any(|pending| pending == place))
    }
}

impl SessionStore {
    /// Records that dux is about to create the worktree `new` names, before git makes
    /// it, as a claim of its own: it only inserts, and no other record at that path
    /// changes until git has made the worktree.
    ///
    /// # Errors
    ///
    /// Fails when the write fails; nothing is written then, and the create must
    /// not make the worktree.
    pub fn claim_worktree_record(&self, new: &NewWorktreeRecord<'_>) -> Result<WorktreeRecordId> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a new worktree")?;
        let id = claim_worktree_record_in(&tx, &self.worktrees_root.now(), new)?;
        tx.commit()
            .context("failed to commit the record of a new worktree")?;
        Ok(id)
    }

    /// Records that git made the worktree claimed as `id`, at `path` as git names
    /// it, with the folder's identity and its repository's git common directory's when each
    /// could be read; a live record left at
    /// `path` under another id, which a link at the claimed path hid, is ended.
    ///
    /// # Errors
    ///
    /// Fails when the write fails; nothing is written then.
    pub fn worktree_record_made(
        &self,
        id: WorktreeRecordId,
        path: &str,
        identity: Option<crate::leftover_folders::FolderIdentity>,
        repository: Option<crate::leftover_folders::FolderIdentity>,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a made worktree")?;
        worktree_record_made_in(
            &tx,
            &self.worktrees_root.now(),
            id,
            path,
            identity,
            repository,
        )?;
        tx.commit()
            .context("failed to commit the record of a made worktree")?;
        Ok(())
    }

    /// Settles the claim `id`, still creating, of a create that cannot show it made its
    /// worktree: git answered with a failure, or the claim was left creating. The claim
    /// says never made; a worktree git lists at its path that no other live record names
    /// gets a record of its own, of unknown origin.
    ///
    /// # Errors
    ///
    /// Fails when the write fails; nothing is written then.
    pub fn settle_claimed_worktree(&self, id: WorktreeRecordId, look: &ClaimLook) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start settling a claim")?;
        settle_claim_in(&tx, &self.worktrees_root.now(), id, look)?;
        tx.commit().context("failed to commit a settled claim")?;
        Ok(())
    }

    /// Records what became of the worktree a failed create claimed as `id` once the
    /// create tried to take it back: removed when a look found it missing or only a
    /// folder left, else still present; when the take-back found nothing at its path and
    /// removed nothing, `folder_gone` says whether git registers a worktree there, and the
    /// record is present while it does or could not be asked, else gone, seen missing.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_record_rolled_back(
        &self,
        id: WorktreeRecordId,
        look: WorktreeLook,
        folder_gone: Option<Registration>,
    ) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a rollback")?;
        worktree_record_rolled_back_in(&tx, &self.worktrees_root.now(), id, look, folder_gone)?;
        tx.commit()
            .context("failed to commit a rollback's record")?;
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
        record_worktree_in(&self.conn, &self.worktrees_root.now(), new, origin, how)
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
        set_worktree_state_in(&self.conn, id, state, reason)
    }

    /// Records that dux recreated the working copy of record `id`, present or found gone with
    /// nothing at its path, which now has `identity`, unknown when `None`: it is present again,
    /// its count one higher, while no other record is live at its path; one being removed, as
    /// when its agent was deleted while the recreate ran, takes the identity and stays being
    /// removed. A record a look found gone for any other reason stays gone.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_record_recreated(
        &self,
        id: WorktreeRecordId,
        identity: Option<crate::leftover_folders::FolderIdentity>,
    ) -> Result<()> {
        worktree_record_recreated_in(&self.conn, id, identity)
    }

    /// Records that a removal left the folder of the worktree at `path` behind:
    /// the worktree being removed there is removed, with its folder left.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_folder_left_behind(&self, path: &str) -> Result<()> {
        worktree_folder_left_behind_in(&self.conn, &self.worktrees_root.now(), path)
    }

    /// Records that the folder left behind at `path` is no longer dux's to list.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn worktree_folder_no_longer_left_behind(&self, path: &str) -> Result<()> {
        worktree_folder_no_longer_left_behind_in(&self.conn, &self.worktrees_root.now(), path)
    }

    /// Records that the worktree `new` names is being removed, for `reason`, writing a
    /// record of unknown origin when dux has none present or being removed, a claim still
    /// creating there settled never made; answers the mark the removal's settle names.
    ///
    /// # Errors
    ///
    /// Fails when the write fails; nothing is written then.
    pub fn worktree_removing(
        &self,
        new: &NewWorktreeRecord<'_>,
        reason: WorktreeStateReason,
    ) -> Result<RemovalMark> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a removal")?;
        let mark = worktree_removing_in(&tx, &self.worktrees_root.now(), new, reason)?;
        tx.commit()
            .context("failed to commit the record of a removal")?;
        Ok(mark)
    }

    /// Settles the record of a worktree being removed once its removal ended, by what a
    /// look found: removed, unless the worktree is still there. Changes nothing once the
    /// record is no longer removing as `mark` says, marked again by a later removal
    /// included.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn settle_removed_worktree(&self, mark: RemovalMark, look: WorktreeLook) -> Result<()> {
        settle_removal_in(&self.conn, mark, look)
    }

    /// Records that a factory reset that stopped part-way removed each of `removed`
    /// and every worktree inside one.
    ///
    /// # Errors
    ///
    /// Fails when a write fails; nothing is written then.
    pub fn worktrees_removed_by_reset(&self, removed: &[std::path::PathBuf]) -> Result<()> {
        let tx = immediate_tx(&self.conn).context("failed to start recording a reset")?;
        for path in removed {
            removed_by_reset_in(&tx, &self.worktrees_root.now(), &path.to_string_lossy())?;
        }
        tx.commit()
            .context("failed to commit what a reset removed")?;
        Ok(())
    }

    /// Records that a look found the present worktree of record `id` no longer one, for
    /// `reason`.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn note_worktree_gone(
        &self,
        id: WorktreeRecordId,
        reason: WorktreeStateReason,
    ) -> Result<()> {
        note_worktree_gone_in(&self.conn, id, reason)
    }

    /// Records that a look found a folder other than the one record `id` names at its path,
    /// having compared it with `compared`, the identity the look read from the record: the
    /// record is gone, replaced, only while it is present and still holds that identity, so a
    /// look that read it before a recreate leaves the recreated worktree as it is. Answers the
    /// live agents whose worktree it is when it changed, else none.
    ///
    /// # Errors
    ///
    /// Fails when the write or the read fails; nothing is written then.
    pub fn note_worktree_replaced(
        &self,
        id: WorktreeRecordId,
        compared: Option<crate::leftover_folders::FolderIdentity>,
    ) -> Result<Vec<String>> {
        let tx =
            immediate_tx(&self.conn).context("failed to start recording a replaced worktree")?;
        let agents = if note_worktree_replaced_in(&tx, id, compared)? {
            live_agents_of_in(&tx, id)?
        } else {
            Vec::new()
        };
        tx.commit()
            .context("failed to commit that a worktree was replaced")?;
        Ok(agents)
    }

    /// Records that a look found the folder dux recorded for record `id` back at its path,
    /// git listing it as a worktree of its project's repository, after a look found another
    /// there: the record is present again, only while it is gone, replaced, still holds
    /// `compared`, the identity the look read from it, and no live record holds its place.
    /// Answers the live agents whose worktree it is when it changed, else none.
    ///
    /// # Errors
    ///
    /// Fails when the write or the read fails; nothing is written then.
    pub fn note_worktree_returned(
        &self,
        id: WorktreeRecordId,
        compared: crate::leftover_folders::FolderIdentity,
    ) -> Result<Vec<String>> {
        let tx =
            immediate_tx(&self.conn).context("failed to start recording a returned worktree")?;
        let agents = if note_worktree_returned_in(&tx, id, compared)? {
            live_agents_of_in(&tx, id)?
        } else {
            Vec::new()
        };
        tx.commit()
            .context("failed to commit that a worktree is back")?;
        Ok(agents)
    }

    /// The live agents whose worktree record a look found replaced by a folder dux cannot
    /// confirm it made, which a start learns once.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn agents_with_replaced_worktrees(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "select a.agent_id from agent_records a join worktree_records w \
             on w.id = a.worktree_id where a.deleted_at is null and w.state = 'gone' \
             and w.state_reason = ?1 order by a.seq",
        )?;
        let agents = stmt
            .query_map(params![WorktreeStateReason::Replaced.as_str()], |row| {
                row.get(0)
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(agents)
    }

    /// The record of the worktree the newest record of agent `agent_id` names, if any, the
    /// agent deleted included.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn agent_worktree_record(&self, agent_id: &str) -> Result<Option<WorktreeRecordId>> {
        Ok(self
            .conn
            .query_row(
                "select worktree_id from agent_records where agent_id = ?1 \
                 order by seq desc limit 1",
                params![agent_id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten()
            .map(WorktreeRecordId))
    }

    /// The worktree record the newest record of agent `agent_id` names, with its state and
    /// the folder identity it holds; `None` when there is none.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn agent_worktree_now(&self, agent_id: &str) -> Result<Option<AgentWorktree>> {
        let found = self
            .conn
            .query_row(
                "select w.id, w.state, w.state_reason, w.dev, w.ino, w.birth_ns, w.path, \
                 w.branch_last, w.path_in_root \
                 from agent_records a join worktree_records w on w.id = a.worktree_id \
                 where a.agent_id = ?1 order by a.seq desc limit 1",
                params![agent_id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        identity_in(row, 3)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(8)?,
                    ))
                },
            )
            .optional()?;
        Ok(found.and_then(
            |(id, state, reason, identity, path, branch_last, path_in_root)| {
                Some(AgentWorktree {
                    id: WorktreeRecordId(id),
                    state: WorktreeState::from_stored(&state)?,
                    reason: reason.as_deref().and_then(WorktreeStateReason::from_stored),
                    identity,
                    path,
                    path_in_root,
                    branch_last,
                })
            },
        ))
    }

    /// Records that the worktree of record `id`, while live, is on `branch` now.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub fn follow_worktree_branch(&self, id: WorktreeRecordId, branch: &str) -> Result<()> {
        follow_worktree_branch_in(&self.conn, id, branch)
    }

    /// Test builds only: how many times dux recreated the working copy of record `id`.
    #[cfg(test)]
    pub(crate) fn worktree_record_recreations_for_tests(&self, id: WorktreeRecordId) -> i64 {
        self.conn
            .query_row(
                "select recreated_count from worktree_records where id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Test builds only: the state of record `id` and why it last changed.
    #[cfg(test)]
    pub(crate) fn worktree_record_state_for_tests(
        &self,
        id: WorktreeRecordId,
    ) -> (String, Option<String>) {
        self.conn
            .query_row(
                "select state, state_reason from worktree_records where id = ?1",
                params![id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap()
    }

    /// The records a create or a removal left without saying how it ended: every
    /// one still creating, and every one removing with no pending removal of it or at
    /// its path or its place under the worktrees folder.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn unsettled_worktree_records(&self) -> Result<Vec<UnsettledWorktree>> {
        let pending = PendingRemovals::read(&self.conn, &self.worktrees_root.now())?;
        let mut stmt = self.conn.prepare(
            "select id, path, state, project_path, path_in_root, branch_first, removals \
             from worktree_records where state in ('creating', 'removing') order by id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, path, state, project_path, place, branch, removal) = row?;
            let state = WorktreeState::from_stored(&state);
            let removal_pending = pending.cover(id, &path, place.as_deref());
            if let Some(state) = state
                && !(state == WorktreeState::Removing && removal_pending)
            {
                out.push(UnsettledWorktree {
                    id: WorktreeRecordId(id),
                    path,
                    state,
                    removal: RemovalMark {
                        id: WorktreeRecordId(id),
                        removal,
                    },
                    project_path,
                    branch,
                });
            }
        }
        Ok(out)
    }

    /// The present records a look holds against git's listing of the repository at `repo`,
    /// project `project_id`'s, and the gone ones a look found replaced whose folder identity
    /// dux recorded and whose place no live record holds, which only the folder dux made coming
    /// back changes; one that names no repository is taken by its project. A record left
    /// removing is a start's to settle, and any other gone one never names a worktree again.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn worktree_records_to_hold(
        &self,
        repo: &str,
        project_id: &str,
    ) -> Result<Vec<HeldRecord>> {
        let mut stmt = self.conn.prepare(&format!(
            "select id, path, path_in_root, repo_dev, repo_ino, repo_birth_ns, dev, ino, birth_ns, \
             state \
             from worktree_records w \
             where (project_path = ?1 or (project_path is null and project_id = ?2)) \
             and (state = 'present' or (state = 'gone' and state_reason = ?3 \
             and ino is not null and {})) order by id",
            no_live_record_at_its_place("w")
        ))?;
        let rows = stmt.query_map(
            params![repo, project_id, WorktreeStateReason::Replaced.as_str()],
            |row| {
                Ok(HeldRecord {
                    id: WorktreeRecordId(row.get(0)?),
                    path: row.get(1)?,
                    path_in_root: row.get(2)?,
                    repository: identity_in(row, 3)?,
                    identity: identity_in(row, 6)?,
                    replaced: row.get::<_, String>(9)? == "gone",
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Where `path` lies under dux's worktrees folder, when it is inside it, as a record
    /// holds it. Never blocks.
    pub(crate) fn worktree_place(&self, path: &str) -> Option<String> {
        self.worktrees_root.now().place_of(path)
    }

    /// Records what git's listing of the repository whose git common directory is
    /// `repository` says of each of `seen`, each change naming its record while it is present:
    /// a record found in another repository is left as it is; one listed is marked as found in
    /// this one, once; one listed with another folder at its path is gone, replaced; one no
    /// longer listed is gone, seen missing when nothing is at its path and no longer a worktree
    /// when its folder is there, but only once it was found in this repository, by a look or
    /// its create. Writes nothing when nothing changes.
    ///
    /// # Errors
    ///
    /// Fails when a write fails; nothing is written then.
    pub fn hold_worktree_records(
        &self,
        seen: &[(HeldRecord, GitListing)],
        repository: crate::leftover_folders::FolderIdentity,
    ) -> Result<HeldVerdicts> {
        let changes: Vec<_> = seen
            .iter()
            .filter(|(record, listing)| match (record.repository, listing) {
                (None, GitListing::Listed | GitListing::Replaced | GitListing::Returned) => true,
                (None, GitListing::Missing | GitListing::Unregistered)
                | (Some(_), GitListing::Listed) => false,
                (
                    Some(found_in),
                    GitListing::Replaced
                    | GitListing::Missing
                    | GitListing::Unregistered
                    | GitListing::Returned,
                ) => found_in.is(&repository),
            })
            .collect();
        let mut verdicts = HeldVerdicts::default();
        if changes.is_empty() {
            return Ok(verdicts);
        }
        let tx = immediate_tx(&self.conn).context("failed to start holding worktree records")?;
        for (record, listing) in changes {
            match listing {
                GitListing::Returned => {
                    if let Some(identity) = record.identity
                        && note_worktree_returned_in(&tx, record.id, identity)?
                    {
                        verdicts.returned.extend(live_agents_of_in(&tx, record.id)?);
                    }
                }
                GitListing::Listed => {
                    tx.execute(
                        "update worktree_records set repo_dev = ?2, repo_ino = ?3, \
                         repo_birth_ns = ?4 where id = ?1 and state = 'present' \
                         and repo_dev is null",
                        params![
                            record.id.0,
                            repository.dev.cast_signed(),
                            repository.ino.cast_signed(),
                            repository.birth_ns,
                        ],
                    )?;
                }
                GitListing::Replaced => {
                    if note_worktree_replaced_in(&tx, record.id, record.identity)? {
                        verdicts.replaced.extend(live_agents_of_in(&tx, record.id)?);
                    }
                }
                GitListing::Missing => {
                    note_worktree_gone_in(&tx, record.id, WorktreeStateReason::SeenMissing)?;
                }
                GitListing::Unregistered => {
                    note_worktree_gone_in(&tx, record.id, WorktreeStateReason::NoLongerAWorktree)?;
                }
            }
        }
        tx.commit()
            .context("failed to commit what git lists of worktree records")?;
        Ok(verdicts)
    }

    /// What the newest record of a worktree dux made or adopted at `path` says to a removal of
    /// dux's own worktree there, as [`RecordToRemove`] tells: present or being removed, or gone
    /// because a look found another folder there.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn worktree_record_to_remove(&self, path: &str) -> Result<RecordToRemove> {
        let found = self
            .conn
            .query_row(
                &format!(
                    "select state, state_reason, dev, ino, birth_ns from worktree_records \
                     where {AT_PATH} and origin <> ?3 and recorded_how not in (?4, ?5) \
                     order by id desc limit 1"
                ),
                params![
                    path,
                    self.worktrees_root.now().place_of(path),
                    WorktreeOrigin::Imported.as_str(),
                    WorktreeRecordedHow::AtRemoval.as_str(),
                    WorktreeRecordedHow::FoundAtClaim.as_str(),
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        identity_in(row, 2)?,
                    ))
                },
            )
            .optional()?;
        let Some((state, reason, identity)) = found else {
            return Ok(RecordToRemove::NotDuxs);
        };
        let reason = reason.as_deref().and_then(WorktreeStateReason::from_stored);
        Ok(match (WorktreeState::from_stored(&state), reason) {
            (Some(WorktreeState::Present | WorktreeState::Removing), _) => {
                RecordToRemove::Duxs(identity)
            }
            (Some(WorktreeState::Gone), Some(WorktreeStateReason::Replaced)) => {
                RecordToRemove::Replaced
            }
            (
                Some(
                    WorktreeState::Creating
                    | WorktreeState::NotMade
                    | WorktreeState::Removed
                    | WorktreeState::Gone,
                )
                | None,
                _,
            ) => RecordToRemove::NotDuxs,
        })
    }

    /// Every worktree the records say dux created that is present, being removed or gone: a
    /// claim still creating is not one git made yet.
    ///
    /// # Errors
    ///
    /// Fails when the read fails.
    pub fn dux_made_worktrees(&self) -> Result<Vec<DuxMadeWorktree>> {
        let mut stmt = self.conn.prepare(
            "select path, path_in_root, project_id, project_name, dev, ino, birth_ns, \
             state = 'gone' from worktree_records \
             where origin = 'created' and state in ('present', 'removing', 'gone') order by id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DuxMadeWorktree {
                path: row.get(0)?,
                path_in_root: row.get(1)?,
                project_id: row.get(2)?,
                project_name: row.get(3)?,
                identity: identity_in(row, 4)?,
                gone: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod agent_tests;

#[cfg(test)]
mod create_tests;

#[cfg(test)]
mod keeping_tests;

#[cfg(test)]
mod removal_tests;

#[cfg(test)]
mod look_tests;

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
    /// same path ends the first record only once git has made the new worktree.
    #[test]
    fn a_claim_becomes_made_or_not_made_and_ends_a_record_at_its_path_once_made() {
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
                None,
            )
            .unwrap();
        store
            .set_worktree_state(failed, WorktreeState::NotMade, None)
            .unwrap();

        assert_eq!(state_of(&store, made).0, "present");
        assert_eq!(state_of(&store, failed).0, "not_made");
        assert_eq!(
            live_worktree_at(&store.conn, &store.worktrees_root.now(), "/real/w/a").unwrap(),
            Some(made)
        );

        let again = store
            .claim_worktree_record(&worktree("/real/w/a", "p1"))
            .unwrap();
        assert_ne!(again, made);
        assert_eq!(state_of(&store, made), ("present".to_string(), None));

        store
            .worktree_record_made(again, "/real/w/a", None, None)
            .unwrap();
        assert_eq!(
            state_of(&store, made),
            ("gone".to_string(), Some("path_reused".to_string()))
        );
        assert_eq!(
            live_worktree_at(&store.conn, &store.worktrees_root.now(), "/real/w/a").unwrap(),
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
    fn a_look_marks_only_a_present_worktree_gone() {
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

        store
            .note_worktree_gone(id, WorktreeStateReason::SeenMissing)
            .unwrap();
        store
            .note_worktree_gone(removing, WorktreeStateReason::SeenMissing)
            .unwrap();
        assert_eq!(
            state_of(&store, id),
            ("gone".to_string(), Some("seen_missing".to_string()))
        );
        assert_eq!(state_of(&store, removing).0, "removing");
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

    /// What the maker decision reads: dux's own worktrees present or being removed, never
    /// a claim still creating, the person's, an unknown one, a removed one, even one that
    /// left its folder, or a gone one.
    #[test]
    fn dux_made_worktrees_are_its_present_and_removing_ones() {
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
        store
            .set_worktree_state(removed, WorktreeState::Removed, None)
            .unwrap();
        store
            .set_worktree_state(left, WorktreeState::Removing, None)
            .unwrap();
        store.worktree_folder_left_behind("/w/left").unwrap();
        store
            .settle_removed_worktree(
                RemovalMark {
                    id: left,
                    removal: 1,
                },
                WorktreeLook::There,
            )
            .unwrap();
        assert_eq!(state_of(&store, left).0, "removed");
        let paths = |store: &SessionStore| -> Vec<String> {
            store
                .dux_made_worktrees()
                .unwrap()
                .into_iter()
                .map(|w| w.path)
                .collect()
        };
        store
            .claim_worktree_record(&worktree("/w/claimed", "p1"))
            .unwrap();
        let gone = record("/w/gone", WorktreeOrigin::Created);
        store
            .note_worktree_gone(gone, WorktreeStateReason::SeenMissing)
            .unwrap();
        assert_eq!(paths(&store), ["/w/live", "/w/gone"]);
        assert_eq!(
            store
                .dux_made_worktrees()
                .unwrap()
                .into_iter()
                .map(|w| w.gone)
                .collect::<Vec<_>>(),
            [false, true]
        );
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
            .note_worktree_gone(gone, WorktreeStateReason::SeenMissing)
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

    /// A recreated working copy keeps its record: present again, counted, with
    /// the new folder's identity, also once a look found it missing; a record a look
    /// found replaced stays gone.
    #[test]
    fn a_recreated_worktree_keeps_its_record_and_counts_the_recreate() {
        let (_dir, store) = store();
        let id = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let gone = store
            .record_worktree(
                &worktree("/w/b", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let replaced = store
            .record_worktree(
                &worktree("/w/c", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .note_worktree_gone(gone, WorktreeStateReason::SeenMissing)
            .unwrap();
        store.note_worktree_replaced(replaced, None).unwrap();
        store.worktree_record_recreated(gone, None).unwrap();
        store.worktree_record_recreated(replaced, None).unwrap();
        assert_eq!(
            state_of(&store, gone),
            ("present".to_string(), Some("recreated".to_string()))
        );
        assert_eq!(
            state_of(&store, replaced),
            ("gone".to_string(), Some("replaced".to_string()))
        );

        for ino in [5, 6] {
            store
                .worktree_record_recreated(
                    id,
                    Some(crate::leftover_folders::FolderIdentity {
                        dev: 1,
                        ino,
                        birth_ns: None,
                    }),
                )
                .unwrap();
        }

        assert_eq!(
            state_of(&store, id),
            ("present".to_string(), Some("recreated".to_string()))
        );
        assert_eq!(
            count(
                &store,
                "select recreated_count * 10 + ino from worktree_records where ino is not null"
            ),
            26
        );
    }

    /// A live worktree's record follows its branch and keeps the first; one
    /// that is no longer there keeps the branch it was last on.
    #[test]
    fn a_live_worktree_follows_its_branch_and_an_ended_one_does_not() {
        let (_dir, store) = store();
        let live = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let removed = store
            .record_worktree(
                &worktree("/w/b", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .set_worktree_state(removed, WorktreeState::Removed, None)
            .unwrap();

        for id in [live, removed] {
            store.follow_worktree_branch(id, "dux/renamed").unwrap();
        }

        let branches = |id: WorktreeRecordId| -> (String, String) {
            store
                .conn
                .query_row(
                    "select branch_first, branch_last from worktree_records where id = ?1",
                    params![id.0],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap()
        };
        assert_eq!(
            branches(live),
            ("dux/otter".to_string(), "dux/renamed".to_string())
        );
        assert_eq!(
            branches(removed),
            ("dux/otter".to_string(), "dux/otter".to_string())
        );
    }

    /// A record left removing is settled by a look at its folder, and a claim left
    /// creating only by what git lists at its path, which never makes it: a worktree git
    /// lists there that no record names gets a record of unknown origin. One in any other
    /// state is left as it is.
    #[test]
    fn a_look_settles_only_a_record_left_removing_and_git_only_a_claim() {
        let (_dir, store) = store();
        let creating = |path| store.claim_worktree_record(&worktree(path, "p1")).unwrap();
        let removing = |path| {
            store
                .record_worktree(
                    &worktree(path, "p1"),
                    WorktreeOrigin::Created,
                    WorktreeRecordedHow::AtCreate,
                )
                .unwrap();
            store
                .worktree_removing(&worktree(path, "p1"), WorktreeStateReason::AgentDelete)
                .unwrap()
        };
        let looks = [
            (removing("/w/3"), WorktreeLook::There, "present"),
            (removing("/w/4"), WorktreeLook::Missing, "removed"),
        ];
        let listed = |path: &str| ClaimLook::Listed {
            path: path.to_string(),
            branch: Some("theirs".to_string()),
        };
        let claims = [
            (creating("/w/2"), listed("/w/2"), "not_made"),
            (creating("/w/7"), ClaimLook::NotListed, "not_made"),
            (removing("/w/8").id, listed("/w/8"), "removing"),
        ];
        let still_creating = creating("/w/1");
        let gone = store
            .record_worktree(
                &worktree("/w/5", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .note_worktree_gone(gone, WorktreeStateReason::SeenMissing)
            .unwrap();

        for (mark, look, _) in looks {
            store.settle_removed_worktree(mark, look).unwrap();
        }
        for (id, look, _) in &claims {
            store.settle_claimed_worktree(*id, look).unwrap();
        }
        store
            .settle_removed_worktree(
                RemovalMark {
                    id: gone,
                    removal: 0,
                },
                WorktreeLook::There,
            )
            .unwrap();
        store
            .settle_removed_worktree(
                RemovalMark {
                    id: still_creating,
                    removal: 0,
                },
                WorktreeLook::Missing,
            )
            .unwrap();

        for (mark, look, state) in looks {
            assert_eq!(state_of(&store, mark.id).0, state, "{look:?}");
        }
        for (id, look, state) in &claims {
            assert_eq!(state_of(&store, *id).0, *state, "{look:?}");
        }
        assert_eq!(state_of(&store, still_creating).0, "creating");
        assert_eq!(state_of(&store, gone).0, "gone");
        assert_eq!(
            store
                .conn
                .query_row(
                    "select origin, recorded_how, state, branch_first from worktree_records \
                     where path = '/w/2' and id <> ?1",
                    params![claims[0].0.0],
                    |row| Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?
                    )),
                )
                .unwrap(),
            (
                "unknown".to_string(),
                "found_at_claim".to_string(),
                "present".to_string(),
                "theirs".to_string()
            )
        );
        assert_eq!(
            count(
                &store,
                "select count(*) from worktree_records where path in ('/w/7', '/w/8')"
            ),
            2,
            "a record of unknown origin only where git lists a worktree no record names"
        );
    }

    /// A folder left behind by a removal its record was never told of marks the record
    /// being removed because of it, never still present, and the settle a start gives it
    /// ends it removed with that reason.
    #[test]
    fn a_folder_left_behind_never_leaves_its_record_present() {
        let (_dir, store) = store();
        let id = store
            .record_worktree(
                &worktree("/w/left", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        store
            .set_worktree_state(
                id,
                WorktreeState::Present,
                Some(WorktreeStateReason::Recreated),
            )
            .unwrap();

        store.worktree_folder_left_behind("/w/left").unwrap();
        assert_eq!(
            state_of(&store, id),
            ("removing".to_string(), Some("left_behind".to_string()))
        );

        let [unsettled] = store
            .unsettled_worktree_records()
            .unwrap()
            .try_into()
            .expect("one record left removing");
        store
            .settle_removed_worktree(unsettled.removal, WorktreeLook::There)
            .unwrap();
        assert_eq!(
            state_of(&store, id),
            ("removed".to_string(), Some("left_behind".to_string()))
        );
    }

    /// A failed create's worktree is removed when its folder is gone after the
    /// rollback, and stays present when the rollback kept it.
    #[test]
    fn a_rolled_back_worktree_is_removed_only_when_its_folder_went() {
        let (_dir, store) = store();
        let record = |path| {
            store
                .record_worktree(
                    &worktree(path, "p1"),
                    WorktreeOrigin::Created,
                    WorktreeRecordedHow::AtCreate,
                )
                .unwrap()
        };
        let went = record("/w/went");
        let kept = record("/w/kept");

        store
            .worktree_record_rolled_back(went, WorktreeLook::Missing, None)
            .unwrap();
        store
            .worktree_record_rolled_back(kept, WorktreeLook::There, None)
            .unwrap();

        assert_eq!(
            state_of(&store, went),
            ("removed".to_string(), Some("create_rollback".to_string()))
        );
        assert_eq!(state_of(&store, kept), ("present".to_string(), None));
    }

    /// Forgetting a finished worktree removal settles the record it marked in the same
    /// transaction: removed when its folder went, present when it stayed.
    #[test]
    fn forgetting_a_removal_settles_its_worktree_record() {
        let (_dir, store) = store();
        let mut ids = Vec::new();
        for (session, path) in [("s1", "/w/went"), ("s2", "/w/stayed")] {
            store
                .record_worktree(
                    &worktree(path, "p1"),
                    WorktreeOrigin::Created,
                    WorktreeRecordedHow::AtCreate,
                )
                .unwrap();
            let mark = store
                .worktree_removing(&worktree(path, "p1"), WorktreeStateReason::AgentDelete)
                .unwrap();
            store
                .conn
                .execute(
                    "insert into pending_worktree_removals \
                     (session_id, label, project_id, project_path, worktree_path, \
                      source_branch, branch_name, initial_branch, branch_provenance, created_at, \
                      worktree_record, worktree_record_removal) \
                     values (?1, 'l', 'p1', '/code/widget', ?2, 'main', 'b', 'b', 'created', 'x', \
                      ?3, ?4)",
                    params![session, path, mark.id.0, mark.removal],
                )
                .unwrap();
            ids.push(mark.id);
        }

        store
            .delete_pending_worktree_removal_settled("s1", Some(WorktreeLook::Missing))
            .unwrap();
        store
            .delete_pending_worktree_removal_settled("s2", Some(WorktreeLook::There))
            .unwrap();

        assert_eq!(
            state_of(&store, ids[0]),
            ("removed".to_string(), Some("agent_delete".to_string()))
        );
        assert_eq!(
            state_of(&store, ids[1]),
            ("present".to_string(), Some("not_removed".to_string()))
        );
        assert_eq!(
            count(&store, "select count(*) from pending_worktree_removals"),
            0
        );
    }

    /// A removal that kept its folder and was retried at once: the first removal's settle,
    /// arriving after the retry marked the record again, names a mark that no longer holds
    /// and changes nothing, so the record ends removed once the retry's worktree is gone.
    #[test]
    fn a_late_settle_of_an_earlier_removal_changes_nothing() {
        let (_dir, store) = store();
        let new = worktree("/w/a", "p1");
        store
            .record_worktree(&new, WorktreeOrigin::Created, WorktreeRecordedHow::AtCreate)
            .unwrap();
        let first = store
            .worktree_removing(&new, WorktreeStateReason::WorktreeManager)
            .unwrap();
        let retry = store
            .worktree_removing(&new, WorktreeStateReason::WorktreeManager)
            .unwrap();

        store
            .settle_removed_worktree(first, WorktreeLook::There)
            .unwrap();
        store
            .settle_removed_worktree(retry, WorktreeLook::Missing)
            .unwrap();

        assert_eq!(first.id, retry.id);
        assert_eq!(
            state_of(&store, retry.id),
            ("removed".to_string(), Some("worktree_manager".to_string()))
        );
    }

    /// The live record at a path is the one present there, not a claim beside it that was
    /// written before it.
    #[test]
    fn the_live_record_at_a_path_is_the_present_one_before_an_older_claim() {
        let (_dir, store) = store();
        let claim = store
            .claim_worktree_record(&worktree("/w/a", "p1"))
            .unwrap();
        store
            .conn
            .execute(
                "insert into worktree_records \
                 (origin, recorded_how, project_id, path, first_known_at, state, state_changed_at) \
                 values ('imported', 'at_import', 'p1', '/w/a', 'x', 'present', 'x')",
                [],
            )
            .unwrap();
        let present = WorktreeRecordId(store.conn.last_insert_rowid());

        let live = live_worktree_at(&store.conn, &store.worktrees_root.now(), "/w/a").unwrap();

        assert_eq!(live, Some(present), "not the claim {claim:?}");
    }

    /// Spellings of one worktree under dux's worktrees folder, which is a link beside a
    /// database whose own folder is reached through a link too, and of one under a project
    /// folder there that is a link, as git names it.
    struct Spellings {
        _dir: tempfile::TempDir,
        store: SessionStore,
        /// The folder of the database, through its link.
        linked: std::path::PathBuf,
        /// That folder as it is.
        real: std::path::PathBuf,
        /// Where the worktrees folder leads.
        disk: std::path::PathBuf,
        /// Where the project folder `linked-project` in it leads.
        project: std::path::PathBuf,
    }

    fn spellings() -> Spellings {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (real, linked) = (base.join("dux"), base.join("dux-link"));
        let (disk, project) = (base.join("disk"), base.join("project-disk"));
        for folder in [&real, &disk, &project] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        std::os::unix::fs::symlink(&disk, real.join("worktrees")).unwrap();
        std::os::unix::fs::symlink(&project, disk.join("linked-project")).unwrap();
        let store = SessionStore::open(&linked.join("sessions.sqlite3")).unwrap();
        Spellings {
            _dir: dir,
            store,
            linked,
            real,
            disk,
            project,
        }
    }

    fn text(path: &std::path::Path) -> &str {
        path.to_str().unwrap()
    }

    /// Two spellings of one worktree never each hold a live record: one recorded as git
    /// names it is the live record of the other spelling, and a worktree git made at a
    /// third spelling ends the record of a fourth.
    #[test]
    fn two_spellings_of_one_worktree_share_its_live_record() {
        let at = spellings();
        let (store, linked, real, disk) = (&at.store, &at.linked, &at.real, &at.disk);
        let by_git = store
            .record_worktree(
                &worktree(text(&disk.join("p/a")), "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let spelled = store
            .record_worktree(
                &worktree(text(&linked.join("worktrees/p/a")), "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        assert_eq!(spelled, by_git);

        let older = store
            .record_worktree(
                &worktree(text(&real.join("worktrees/p/b")), "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();
        let claim = store
            .claim_worktree_record(&worktree(text(&linked.join("worktrees/p/b")), "p1"))
            .unwrap();
        store
            .worktree_record_made(claim, text(&disk.join("p/b")), None, None)
            .unwrap();

        assert_eq!(
            state_of(store, older),
            ("gone".to_string(), Some("path_reused".to_string()))
        );
        assert_eq!(state_of(store, claim).0, "present");
        assert_eq!(
            count(
                store,
                "select count(*) from worktree_records where state = 'present'"
            ),
            2
        );
    }

    /// A worktree under a project folder in dux's worktrees folder that is itself a link
    /// holds its place there, named as the link is, however git names it.
    #[test]
    fn a_worktree_under_a_linked_project_folder_holds_its_place() {
        let at = spellings();
        let id = at
            .store
            .record_worktree(
                &worktree(text(&at.project.join("otter")), "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();

        let place: Option<String> = at
            .store
            .conn
            .query_row(
                "select path_in_root from worktree_records where id = ?1",
                params![id.0],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(place.as_deref(), Some("linked-project/otter"));
    }

    /// The worktrees folder is read from disk once in a run, however often a database
    /// beside it is opened, two opens asking while the folder has not answered included.
    #[test]
    fn the_worktrees_folder_is_read_once_per_run() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.sqlite3");
        let spelled = dir.path().join("worktrees");
        std::fs::create_dir(&spelled).unwrap();
        let silenced = crate::folder_wait::silence(&spelled);
        let racing = std::sync::Arc::new(std::sync::Barrier::new(2));
        let opens: Vec<_> = (0..2)
            .map(|_| {
                let (db, racing) = (db.clone(), std::sync::Arc::clone(&racing));
                std::thread::spawn(move || {
                    racing.wait();
                    RootBeside::of(&db)
                })
            })
            .collect();
        for open in opens {
            open.join().unwrap();
        }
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
        drop(SessionStore::open(&db).unwrap());

        for _ in 0..3 {
            drop(SessionStore::open_live(&db).unwrap());
        }
        drop(SessionStore::open(&db).unwrap());

        // A read asked for after another ended, as when it ends between an open's check
        // and its ask, takes the answer the first one gave.
        read_root_once(&spelled);
        let reads = ROOT_READS
            .lock()
            .unwrap()
            .iter()
            .filter(|read| **read == spelled)
            .count();
        assert_eq!(reads, 1);
    }

    /// A read of the worktrees folder that ends with no answer is said in dux.log as lasting
    /// until a later open reads the folder, which the next open asks for again.
    #[test]
    fn a_read_of_the_worktrees_folder_that_never_answers_promises_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let spelled = dir.path().join("worktrees");
        let ((), logged) = crate::logger::capture_for_test(|| {
            say_slow_root(&spelled, RootRead::Never);
        });
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert!(!logged[0].contains("until it does"), "{logged:?}");
        assert!(
            logged[0].contains("until a later open of the session database reads it"),
            "{logged:?}"
        );
    }

    /// A removal of a worktree whose only record is a claim still creating never says dux
    /// created what it removes: the claim is settled never made, and the removal marks a
    /// record of unknown origin of its own.
    #[test]
    fn a_removal_settles_a_claim_still_creating_and_marks_a_record_of_unknown_origin() {
        let (_dir, store) = store();
        let claim = store
            .claim_worktree_record(&worktree("/w/a", "p1"))
            .unwrap();

        let mark = store
            .worktree_removing(&worktree("/w/a", "p1"), WorktreeStateReason::AgentDelete)
            .unwrap();
        store
            .settle_removed_worktree(mark, WorktreeLook::Missing)
            .unwrap();

        assert_ne!(mark.id, claim);
        assert_eq!(state_of(&store, claim), ("not_made".to_string(), None));
        let removed: (String, String, Option<String>) = store
            .conn
            .query_row(
                "select origin, state, state_reason from worktree_records where id = ?1",
                params![mark.id.0],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            removed,
            (
                "unknown".to_string(),
                "removed".to_string(),
                Some("agent_delete".to_string())
            )
        );
    }

    /// A folder left behind at a path is marked only on a record of a worktree that was
    /// there, never on a claim still creating.
    #[test]
    fn a_folder_left_behind_never_marks_a_claim_still_creating() {
        let (_dir, store) = store();
        let claim = store
            .claim_worktree_record(&worktree("/w/a", "p1"))
            .unwrap();

        store.worktree_folder_left_behind("/w/a").unwrap();

        let marked: (String, bool) = store
            .conn
            .query_row(
                "select state, folder_left_behind from worktree_records where id = ?1",
                params![claim.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(marked, ("creating".to_string(), false));
    }

    /// The forms that take a connection write inside the caller's transaction
    /// and commit nothing of their own: a rollback undoes them.
    #[test]
    fn the_transaction_forms_commit_nothing_of_their_own() {
        let (_dir, store) = store();
        let id = store
            .record_worktree(
                &worktree("/w/a", "p1"),
                WorktreeOrigin::Created,
                WorktreeRecordedHow::AtCreate,
            )
            .unwrap();

        let tx = immediate_tx(&store.conn).unwrap();
        claim_worktree_record_in(&tx, &store.worktrees_root.now(), &worktree("/w/b", "p1"))
            .unwrap();
        note_worktree_gone_in(&tx, id, WorktreeStateReason::SeenMissing).unwrap();
        set_worktree_state_in(&tx, id, WorktreeState::Removed, None).unwrap();
        drop(tx);

        assert_eq!(count(&store, "select count(*) from worktree_records"), 1);
        assert_eq!(state_of(&store, id), ("present".to_string(), None));
    }
}
