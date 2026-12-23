//! Worktree folders a delete left behind, and the worktree manager's
//! confirmed delete of one.
//!
//! A folder git could not remove is recorded in the session database with the
//! branches it kept and its identity (device, inode, birth time), and both
//! worktree managers list it as a row. dux deletes one only on the user's
//! confirmed request, and only while the record still matches the folder on
//! disk; a folder that is gone or replaced is never deleted, and its record
//! stays while a branch it kept is still there.

use std::path::{Path, PathBuf};

use crate::config::DuxPaths;
use crate::git::{self, KeptBranch, KeptBranchDeletion};
use crate::model::{BranchProvenance, Project};
use crate::prose::Prose;
use crate::worktree_manager::BusyFolder;
use crate::worktree_ops::WorktreeOps;

/// Which folder a record is about: a path names whatever is there now, and a
/// new folder at the same path is not the one that was left behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderIdentity {
    /// The device number, kept for the record: it is handed out when a filesystem is mounted
    /// and can change at a remount or a reboot, so it decides nothing.
    pub dev: u64,
    /// The inode number.
    pub ino: u64,
    /// The birth time in nanoseconds since the epoch, where the filesystem
    /// keeps one: an inode number can be reused by a folder made later.
    pub birth_ns: Option<i64>,
}

impl FolderIdentity {
    /// Whether `now` is the folder this identity was recorded for: inodes must match, and
    /// birth times too when both sides have one; a filesystem that reports none, now or when
    /// it was recorded, leaves the inode to decide. The device number is not compared.
    pub(crate) fn is(&self, now: &FolderIdentity) -> bool {
        self.ino == now.ino
            && match (self.birth_ns, now.birth_ns) {
                (Some(recorded), Some(now)) => recorded == now,
                (None, _) | (_, None) => true,
            }
    }
}

/// A left-over folder as the session database keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftoverFolderRecord {
    /// The canonical path of the folder at the failure.
    pub path: String,
    /// The project whose worktree it was.
    pub project_id: String,
    /// The branches kept because the folder was left behind, each at the
    /// commit it pointed at then (none when git could not be asked).
    pub branches: Vec<KeptBranch>,
    /// The agent's branch provenance; `None` when the worktree manager's own
    /// removal left the folder (there was no agent).
    pub provenance: Option<BranchProvenance>,
    /// The folder's identity.
    pub identity: FolderIdentity,
}

/// The folder's identity, `None` when the path is not a real directory (gone,
/// a symbolic link, a file). Not followed through a link at the path itself.
pub(crate) fn folder_identity(path: &Path) -> std::io::Result<Option<FolderIdentity>> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_dir() => Ok(Some(FolderIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
            birth_ns: meta
                .created()
                .ok()
                .and_then(|born| born.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|since| i64::try_from(since.as_nanos()).ok()),
        })),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// What is at a path, against the folder identity a record holds for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordedFolder {
    /// The folder the record names is there, or a folder is there and the record holds no
    /// identity to compare it with.
    Same,
    /// Something other than the recorded folder is there: another folder, a link, a file.
    Other,
    /// Nothing is there.
    Missing,
    /// The path could not be read, or did not answer in time.
    Unread,
}

/// What a look at a path found, as [`identity_look`] answers it: a folder with its identity
/// and the real path the path leads to, or nothing there, with the real path it would have
/// through its parent when the parent answers.
#[derive(Clone, Debug, PartialEq, Eq)]
enum IdentityAt {
    Folder(FolderIdentity, PathBuf),
    NotAFolder,
    Missing(Option<PathBuf>),
    Unread,
}

/// The looks at folder identities under way, by path.
static IDENTITY_LOOKS: crate::folder_wait::Looks<PathBuf, IdentityAt> =
    crate::folder_wait::Looks::new();

/// The real path `path` would have, its parent resolved with every link followed, while the
/// parent is there and `path` itself is not; `None` when the parent cannot be resolved.
/// Blocking.
fn real_through_parent(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?.canonicalize().ok()?;
    Some(parent.join(path.file_name()?))
}

/// Test builds only: whether a look at the identity of the folder at `path` is under way.
#[cfg(test)]
pub(crate) fn identity_looked_at(path: &Path) -> bool {
    !IDENTITY_LOOKS.under_way(|key| key == path).is_empty()
}

/// Looks at the identity of the folder `path` leads to on a thread of its own, or joins the
/// look under way.
fn identity_look(path: &Path) -> crate::folder_wait::Look<IdentityAt> {
    let path = path.to_path_buf();
    IDENTITY_LOOKS.ask(&path.clone(), move || {
        crate::folder_wait::reach_disk(&path);
        let real = match path.canonicalize() {
            Ok(real) => real,
            Err(err) => {
                return match err.kind() {
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                        IdentityAt::Missing(real_through_parent(&path))
                    }
                    _ => IdentityAt::Unread,
                };
            }
        };
        match folder_identity(&real) {
            Ok(Some(identity)) => IdentityAt::Folder(identity, real),
            Ok(None) => IdentityAt::NotAFolder,
            Err(_) => IdentityAt::Unread,
        }
    })
}

/// What is at `path` against `recorded`, the identity a record holds, by a look that waits at
/// most `limit`: a record with no identity trusts any folder there. Blocking for `limit` at most.
pub(crate) fn recorded_folder_within(
    path: &Path,
    recorded: Option<FolderIdentity>,
    limit: std::time::Duration,
) -> RecordedFolder {
    against_record(identity_look(path).wait_within(limit), recorded).0
}

/// What is at each of `paths` against the identity a record holds for it, as
/// [`recorded_folder_within`] says, by looks begun together that share one deadline, `limit`
/// from now, with the real folder the path leads to when a folder answered, or would lead to
/// through its parent when nothing is there. Blocking for `limit` at most in all.
pub(crate) fn recorded_folders_within(
    paths: &[(PathBuf, Option<FolderIdentity>)],
    limit: std::time::Duration,
) -> Vec<(RecordedFolder, Option<PathBuf>)> {
    let deadline = std::time::Instant::now() + limit;
    let looks: Vec<_> = paths.iter().map(|(path, _)| identity_look(path)).collect();
    looks
        .iter()
        .zip(paths)
        .map(|(look, (_, recorded))| against_record(look.wait_until(deadline), *recorded))
        .collect()
}

/// What a look's answer `found` says against `recorded`, with the real folder it found, or the
/// real path a missing one would have.
fn against_record(
    found: crate::folder_wait::Late<IdentityAt>,
    recorded: Option<FolderIdentity>,
) -> (RecordedFolder, Option<PathBuf>) {
    match found {
        crate::folder_wait::Late::Answered(IdentityAt::Folder(now, real)) => match recorded {
            Some(recorded) if !recorded.is(&now) => (RecordedFolder::Other, Some(real)),
            Some(_) | None => (RecordedFolder::Same, Some(real)),
        },
        crate::folder_wait::Late::Answered(IdentityAt::NotAFolder) => (RecordedFolder::Other, None),
        crate::folder_wait::Late::Answered(IdentityAt::Missing(real)) => {
            (RecordedFolder::Missing, real)
        }
        crate::folder_wait::Late::Answered(IdentityAt::Unread)
        | crate::folder_wait::Late::Waiting
        | crate::folder_wait::Late::Never => (RecordedFolder::Unread, None),
    }
}

/// What a look at the folder of a worktree record being removed finds at `path`, the folder's
/// identity included, for its settle to compare with the one recorded; `None` when it could
/// not be read. Blocking for as long as the drive takes: a caller runs it on a thread of its
/// own.
pub(crate) fn worktree_look(path: &Path) -> Option<crate::storage::WorktreeLook> {
    crate::folder_wait::reach_disk(path);
    match path.canonicalize() {
        Ok(real) => match folder_identity(&real) {
            Ok(Some(identity)) => Some(crate::storage::WorktreeLook::Folder(identity)),
            Ok(None) => Some(crate::storage::WorktreeLook::NotAFolder),
            Err(_) => None,
        },
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Some(crate::storage::WorktreeLook::Missing)
        }
        Err(_) => None,
    }
}

/// What is at a record's path now.
enum FolderState {
    /// The folder that was left behind.
    Present,
    /// Nothing, or something else: a different folder, a link, a file.
    Gone,
    /// The path could not be read.
    Unreadable(String),
}

fn folder_state(record: &LeftoverFolderRecord) -> FolderState {
    match folder_identity(Path::new(&record.path)) {
        Ok(Some(now)) if record.identity.is(&now) => FolderState::Present,
        Ok(_) => FolderState::Gone,
        Err(err) => FolderState::Unreadable(err.to_string()),
    }
}

/// Record the folder `leftover` names for `project_id`'s worktree manager and
/// mark the error as listed there when the record was written. Nothing is written
/// (and the message sends the user to delete it by hand) when the project is
/// gone, the folder is not a real directory, its path is not text, or the
/// database cannot be written. A worker thread's call.
pub(crate) fn record_leftover(
    db_path: &Path,
    repo: &Path,
    project_id: &str,
    provenance: Option<BranchProvenance>,
    leftover: &mut git::LeftoverWorktreeFolder,
) {
    let written = (|| -> anyhow::Result<bool> {
        let canonical = std::fs::canonicalize(&leftover.path)?;
        let Some(identity) = folder_identity(&canonical)? else {
            return Ok(false);
        };
        let Some(path) = canonical.to_str() else {
            return Ok(false);
        };
        let store = crate::storage::SessionStore::open_live(db_path)?;
        let mut branches: Vec<KeptBranch> = leftover
            .kept_branches
            .iter()
            .map(|kept| KeptBranch {
                provenance,
                ..kept.clone()
            })
            .collect();
        // A path recorded before keeps the branches of that record that are
        // still there, each with its own commit and provenance, so they stay
        // visible.
        if let Some(earlier) = store
            .load_leftover_folders(project_id)?
            .into_iter()
            .find(|record| record.path == path)
        {
            for kept in earlier.branches {
                let still_there = !matches!(git::resolve_branch_oid(repo, &kept.name), Ok(None));
                if still_there && !branches.iter().any(|branch| branch.name == kept.name) {
                    branches.push(kept);
                }
            }
        }
        store.record_leftover_folder(&LeftoverFolderRecord {
            path: path.to_string(),
            project_id: project_id.to_string(),
            branches,
            provenance,
            identity,
        })
    })();
    leftover.in_manager = match written {
        Ok(written) => written,
        Err(err) => {
            crate::logger::warn(&format!(
                "could not record the left-over folder {} for the worktree manager: {err:#}",
                leftover.path.display()
            ));
            false
        }
    };
}

/// [`record_leftover`] for whatever a removal returned: a no-op unless it is a
/// left-over folder.
pub(crate) fn record_if_leftover(
    db_path: &Path,
    repo: &Path,
    project_id: &str,
    provenance: Option<BranchProvenance>,
    mut err: anyhow::Error,
) -> anyhow::Error {
    if let Some(leftover) = err.downcast_mut::<git::LeftoverWorktreeFolder>() {
        record_leftover(db_path, repo, project_id, provenance, leftover);
    }
    err
}

/// One left-over folder row of the worktree manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftoverFolder {
    /// The folder.
    pub path: PathBuf,
    /// Whether the folder is still there. `false` when it was deleted by hand
    /// or replaced by something else, while a branch it kept is still there:
    /// the row is then about that branch, and nothing at the path is deleted.
    pub folder_present: bool,
    /// The kept branches a delete can remove, by name: each still points
    /// where it did and no other worktree has it checked out.
    pub branches: Vec<String>,
    /// The kept branches a delete would keep, each with why.
    pub undeletable: Vec<UndeletableBranch>,
    /// The provenance the dialog warns by and defaults its box from: the
    /// first deletable branch's that is not dux's, else the record's.
    pub provenance: Option<BranchProvenance>,
    /// What left the folder behind.
    pub left_by: LeftBy,
    /// What is using the folder now, when something is; such a row offers no
    /// delete.
    pub busy: Option<String>,
}

/// A kept branch that a delete would not remove, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndeletableBranch {
    /// The branch.
    pub name: String,
    /// Why it is kept.
    pub why: BranchBlock,
}

/// Why dux will not delete a kept branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchBlock {
    /// No commit was recorded for it, so whether it changed cannot be told.
    NoCommit,
    /// Another worktree has it checked out (the path as shown).
    CheckedOut {
        /// Where.
        path: String,
    },
    /// It points somewhere else than when the folder was left behind.
    Moved,
    /// git could not be asked about it.
    Unchecked {
        /// git's error.
        reason: String,
    },
}

impl LeftoverFolder {
    /// Whether the delete dialog ticks "also delete the branch" to begin with:
    /// for a branch dux created or the user already asked to delete, never for
    /// one that predates its agent.
    pub fn deletes_branches_by_default(&self) -> bool {
        self.provenance
            .is_none_or(|provenance| provenance.dux_may_delete_branch())
    }

    /// Whether the row offers a delete at all: there is a folder to delete,
    /// or a kept branch a delete can remove.
    pub fn offers_delete(&self) -> bool {
        self.folder_present || !self.branches.is_empty()
    }
}

/// What listing makes of one kept branch: gone, deletable, or kept with why.
enum KeptState {
    Gone,
    Deletable,
    Kept(BranchBlock),
}

fn kept_state(repo: &Path, kept: &KeptBranch) -> KeptState {
    let now = match git::resolve_branch_oid(repo, &kept.name) {
        Ok(None) => return KeptState::Gone,
        Ok(Some(now)) => now,
        Err(err) => {
            return KeptState::Kept(BranchBlock::Unchecked {
                reason: format!("{err:#}"),
            });
        }
    };
    match kept.oid.as_deref() {
        None => return KeptState::Kept(BranchBlock::NoCommit),
        Some(recorded) if recorded != now => return KeptState::Kept(BranchBlock::Moved),
        Some(_) => {}
    }
    match git::branch_checked_out_in(repo, &kept.name) {
        Ok(None) => KeptState::Deletable,
        Ok(Some(path)) => KeptState::Kept(BranchBlock::CheckedOut {
            path: crate::home_path::shorten_home(&path),
        }),
        Err(err) => KeptState::Kept(BranchBlock::Unchecked {
            reason: format!("{err:#}"),
        }),
    }
}

/// The left-over folders recorded for `project`, for its worktree manager; a
/// record whose folder is a registered worktree again, or is gone with none of
/// its branches left, is forgotten. Reads the database and runs git, so worker
/// threads only.
pub fn list_leftover_folders(
    project: &Project,
    paths: &DuxPaths,
    ops: &WorktreeOps,
    busy: &[BusyFolder],
) -> Vec<LeftoverFolder> {
    list_leftover_folders_with_origins(project, paths, ops, busy)
        .into_iter()
        .map(|listed| listed.folder)
        .collect()
}

/// A left-over folder with where each branch a delete can remove came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedLeftoverFolder {
    /// The folder.
    pub folder: LeftoverFolder,
    /// The origin of each of `folder.branches`, in the same order: `None` for
    /// one the worktree manager's own removal kept.
    pub branch_origins: Vec<Option<BranchProvenance>>,
}

/// [`list_leftover_folders`], with each deletable branch's own origin.
pub fn list_leftover_folders_with_origins(
    project: &Project,
    paths: &DuxPaths,
    ops: &WorktreeOps,
    busy: &[BusyFolder],
) -> Vec<ListedLeftoverFolder> {
    let store = match crate::storage::SessionStore::open_live(&paths.sessions_db_path) {
        Ok(store) => store,
        Err(err) => {
            crate::logger::warn(&format!("could not read the left-over folders: {err:#}"));
            return Vec::new();
        }
    };
    let records = match store.load_leftover_folders(&project.id) {
        Ok(records) => records,
        Err(err) => {
            crate::logger::warn(&format!("could not read the left-over folders: {err:#}"));
            return Vec::new();
        }
    };
    let repo = Path::new(&project.path);
    records
        .into_iter()
        .filter_map(|record| {
            let path = PathBuf::from(&record.path);
            let folder_present = match folder_state(&record) {
                // Unreadable is not gone: listed, and the delete decides.
                FolderState::Present | FolderState::Unreadable(_) => true,
                FolderState::Gone => false,
            };
            let mut deletable = Vec::new();
            let mut undeletable = Vec::new();
            for kept in &record.branches {
                match kept_state(repo, kept) {
                    KeptState::Gone => {}
                    KeptState::Deletable => deletable.push(kept),
                    KeptState::Kept(why) => undeletable.push(UndeletableBranch {
                        name: kept.name.clone(),
                        why,
                    }),
                }
            }
            // A record lives as long as there is something left to do with
            // it: its folder, or a kept branch that still exists.
            let forget = if folder_present {
                git::worktree_registration_checked(repo, &path).unwrap_or(false)
            } else {
                deletable.is_empty() && undeletable.is_empty()
            };
            if forget {
                if let Err(err) = store.delete_leftover_folder(&record.path, &record.identity) {
                    crate::logger::warn(&format!(
                        "could not forget the left-over folder {}: {err:#}",
                        record.path
                    ));
                }
                return None;
            }
            let busy = if ops.is_being_removed(&path) {
                Some("it is being deleted".to_string())
            } else if ops
                .holders(&path)
                .contains(&crate::worktree_ops::WorktreeOpKind::CreateAgent)
            {
                Some("an agent is being created in it".to_string())
            } else {
                crate::worktree_manager::in_use_by(&path, None, busy)
            };
            let provenance = deletable
                .iter()
                .map(|kept| kept.provenance)
                .find(|provenance| !provenance.is_none_or(|p| p.dux_may_delete_branch()))
                .unwrap_or(record.provenance);
            Some(ListedLeftoverFolder {
                branch_origins: deletable.iter().map(|kept| kept.provenance).collect(),
                folder: LeftoverFolder {
                    path,
                    folder_present,
                    branches: deletable.iter().map(|kept| kept.name.clone()).collect(),
                    undeletable,
                    provenance,
                    left_by: if record.provenance.is_some() {
                        LeftBy::Agent
                    } else {
                        LeftBy::Manager
                    },
                    busy,
                },
            })
        })
        .collect()
}

/// What happened to one branch kept with a left-over folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchFate {
    /// Deleted, as asked.
    Deleted,
    /// Kept, as the user chose; it is still there.
    Kept,
    /// Gone before dux got to it.
    AlreadyGone,
    /// Kept because it points somewhere else than when the folder was left
    /// behind.
    Moved,
    /// git refused; the branch is still there.
    Refused {
        /// Why.
        reason: String,
    },
    /// git could not be asked about it, so it was kept.
    CheckFailed {
        /// git's error.
        reason: String,
    },
    /// Kept because no commit was recorded for it, so whether it moved since
    /// cannot be told.
    Unverifiable,
}

/// One branch and what happened to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftoverBranchOutcome {
    /// The branch.
    pub name: String,
    /// What happened to it.
    pub fate: BranchFate,
}

/// What a Delete folder request came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeftoverRemovalOutcome {
    /// Not inside dux's worktrees root for the project.
    NotManaged,
    /// The folder holds the project's own repository.
    HoldsProjectCheckout,
    /// dux has no record of a left-over folder there.
    NotLeftover,
    /// The path could not be read.
    Unreadable {
        /// The filesystem's error.
        reason: String,
    },
    /// Another filesystem is mounted at or inside the folder, or dux cannot
    /// tell whether one is, so nothing was deleted.
    Mounted {
        /// The refusal, naming the mount.
        prose: crate::prose::Prose,
    },
    /// The folder or its project does not answer, or stopped answering meanwhile.
    NoAnswer {
        /// The sentence naming the folder and what to do.
        prose: crate::prose::Prose,
    },
    /// The path is reached through a symbolic link.
    Symlink,
    /// git could not say whether the path is, or holds, a worktree.
    GitUnknown {
        /// git's error.
        reason: String,
    },
    /// git lists the path as a worktree again.
    Registered,
    /// A worktree of the repository, or another repository, is inside it.
    HoldsCheckout {
        /// Where.
        path: PathBuf,
    },
    /// A subfolder could not be read, so whether a checkout is in it cannot
    /// be told.
    Unlookable {
        /// The subfolder.
        path: PathBuf,
        /// The filesystem's error.
        reason: String,
    },
    /// A removal of the folder is already running.
    BeingRemoved,
    /// Something is using the folder.
    Busy {
        /// What.
        reason: crate::engine::KeptReason,
    },
    /// The delete failed part-way; what is left. The record stays.
    StillThere {
        /// Up to a handful of what is left, relative to the folder.
        leftovers: Vec<String>,
        /// How many more.
        more: usize,
        /// The filesystem's error.
        error: String,
    },
    /// The folder was deleted.
    Removed {
        /// What happened to each recorded branch.
        branches: Vec<LeftoverBranchOutcome>,
    },
    /// The folder was already gone (or replaced, and left alone); only the
    /// branches were acted on.
    FolderAlreadyGone {
        /// What happened to each recorded branch.
        branches: Vec<LeftoverBranchOutcome>,
    },
}

/// A Delete folder request the engine admitted against live state.
/// [`Self::run`] does the rest on a worker thread.
#[derive(Debug)]
pub struct AdmittedLeftoverRemoval {
    pub(crate) ops: WorktreeOps,
    /// The record of the ticked branches in `ops`, from the admission until the
    /// delete ends, when this drops.
    pub(crate) _branches: Option<crate::worktree_ops::BranchDeleteTicket>,
    pub(crate) project: Project,
    pub(crate) paths: DuxPaths,
    pub(crate) requested: PathBuf,
    /// The branches the user ticked, by name; only those the record kept are
    /// ever deleted.
    pub(crate) delete_branches: Vec<String>,
    pub(crate) wait: std::time::Duration,
    pub(crate) registry: crate::process_sessions::AgentProcessRegistry,
    /// Where the deletion says how it ended when a folder stopped answering
    /// meanwhile and answered again later.
    pub(crate) told: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
    /// The key of the final that said so, which what `told` hears replaces.
    pub(crate) late_key: Option<String>,
}

/// Whether `path` is strictly inside `root` and no component from `root` down
/// to it is a symbolic link. `root` must be canonical.
fn contained_without_links(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    if relative.as_os_str().is_empty() {
        return false;
    }
    let mut walked = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            return false;
        };
        walked.push(part);
        match std::fs::symlink_metadata(&walked) {
            Ok(meta) if !meta.file_type().is_symlink() => {}
            _ => return false,
        }
    }
    true
}

/// The worktrees git lists for the repository at `repo` that are `folder` or
/// inside it and whose folder is there: a registration whose folder is gone
/// loses nothing when `folder` goes. Each is spelled under `folder` as
/// written, not as git resolved it. Blocking: runs git.
///
/// # Errors
///
/// git's error, when it cannot list the repository's worktrees.
pub fn registered_worktrees_within(repo: &Path, folder: &Path) -> Result<Vec<PathBuf>, String> {
    let listed = git::list_worktrees(repo).map_err(|err| format!("{err:#}"))?;
    Ok(listed
        .into_iter()
        .map(|worktree| worktree.path)
        .filter(|path| crate::worktree_ops::folder_contains(folder, path))
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .map(|path| crate::worktree_ops::as_written_under(folder, &path))
        .collect())
}

/// A worktree git lists for the repository at `repo` strictly inside `folder`,
/// whose folder is there: removing `folder` would delete it. Every removal of a
/// worktree folder asks this right before it removes; a `folder` that is gone
/// holds nothing, and git is not asked. Blocking: runs git.
///
/// # Errors
///
/// git's error, when it cannot list the repository's worktrees.
pub fn registered_worktree_inside(repo: &Path, folder: &Path) -> Result<Option<PathBuf>, String> {
    if std::fs::symlink_metadata(folder).is_err() {
        return Ok(None);
    }
    let own = crate::worktree_ops::path_key(folder);
    Ok(registered_worktrees_within(repo, folder)?
        .into_iter()
        .find(|path| crate::worktree_ops::path_key(path) != own))
}

/// A git worktree a folder's removal would delete with it, or why dux cannot
/// tell whether there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeInside {
    /// git lists it for the repository it was asked about.
    Listed(PathBuf),
    /// Its `.git` file, found in the folder, points at a repository's
    /// `worktrees` folder: a worktree of a repository git was not asked about,
    /// or one git could not be asked about.
    Marked(PathBuf),
    /// dux could not look through the folder: where it stopped and why, and
    /// what git said when it could not list the repository either.
    Undecided {
        /// The subfolder dux could not read.
        path: PathBuf,
        /// Why.
        reason: String,
    },
}

impl WorktreeInside {
    /// The sentence part that says what is inside `folder`, ending where the
    /// caller says what it does about it: "the worktree at <path>, which git
    /// lists, is inside it, and removing this one would delete it".
    pub fn prose(&self) -> Prose {
        match self {
            Self::Listed(inner) => Prose::new()
                .text("the worktree at ")
                .name(crate::home_path::shorten_home(inner))
                .text(", which git lists, is inside it, and removing this one would delete it"),
            Self::Marked(inner) => Prose::new()
                .text("the worktree at ")
                .name(crate::home_path::shorten_home(inner))
                .text(" is inside it, and removing this one would delete it"),
            Self::Undecided { path, reason } => Prose::new()
                .text(
                    "dux could not look through it for a worktree inside, since it could not read ",
                )
                .name(crate::home_path::shorten_home(path))
                .text(format!(" ({reason})")),
        }
    }

    /// The same as plain text, for a surface with no chips.
    pub fn plain(&self) -> String {
        self.prose().plain()
    }
}

/// Whether the `.git` file at the top of `folder` counts as a worktree inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnGitFile {
    /// It is the folder's own: the folder is the worktree being removed.
    IsItself,
    /// It is a worktree inside the folder like any other: the folder is not
    /// itself a worktree.
    IsInside,
}

/// A git worktree inside `folder` that removing it would delete. git's list of
/// `repo`, when there is one, is asked first; then the folder itself is looked
/// through, without following links, for a `.git` file that points at a
/// repository's `worktrees` folder, which finds a worktree of any repository,
/// and one whose repository git cannot be asked about. Not finding one, when
/// git could not answer, is an answer; a subfolder dux cannot read is not, and
/// is [`WorktreeInside::Undecided`]. A `folder` that is gone holds nothing.
/// Blocking: runs git and walks the folder.
pub fn worktree_inside(
    folder: &Path,
    repo: Option<&Path>,
    own: OwnGitFile,
) -> Option<WorktreeInside> {
    worktree_inside_but(folder, repo, own, &|_| false)
}

/// [`worktree_inside`], passing over each worktree `going` says is on its
/// way out already, such as one whose own removal dux is running.
pub fn worktree_inside_but(
    folder: &Path,
    repo: Option<&Path>,
    own: OwnGitFile,
    going: &dyn Fn(&Path) -> bool,
) -> Option<WorktreeInside> {
    if std::fs::symlink_metadata(folder).is_err() {
        return None;
    }
    if let Some(repo) = repo {
        let own_key = crate::worktree_ops::path_key(folder);
        match registered_worktrees_within(repo, folder) {
            Ok(within) => {
                if let Some(inner) = within
                    .into_iter()
                    .find(|inner| crate::worktree_ops::path_key(inner) != own_key && !going(inner))
                {
                    return Some(WorktreeInside::Listed(inner));
                }
            }
            Err(error) => crate::logger::warn(&format!(
                "git could not list the worktrees of {} to tell whether one is inside {}, so dux \
                 looks through the folder instead: {error}",
                repo.display(),
                folder.display()
            )),
        }
    }
    worktree_marker_inside(folder, own, going)
}

/// The first worktree whose `.git` file lies in `folder`, as
/// [`worktree_inside`] looks for one; `.git` folders are not entered.
fn worktree_marker_inside(
    folder: &Path,
    own: OwnGitFile,
    going: &dyn Fn(&Path) -> bool,
) -> Option<WorktreeInside> {
    // A subfolder dux cannot read leaves the answer open, but a worktree found
    // anywhere else still settles it.
    let mut unread = None;
    let mut walk = walkdir::WalkDir::new(folder)
        .follow_links(false)
        .min_depth(1)
        .into_iter();
    while let Some(entry) = walk.next() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                unread.get_or_insert_with(|| WorktreeInside::Undecided {
                    path: err
                        .path()
                        .map_or_else(|| folder.to_path_buf(), Path::to_path_buf),
                    reason: err
                        .io_error()
                        .map_or_else(|| err.to_string(), ToString::to_string),
                });
                continue;
            }
        };
        if entry.file_name() != ".git" {
            continue;
        }
        if entry.file_type().is_dir() {
            walk.skip_current_dir();
            continue;
        }
        let at_the_top = entry.depth() == 1;
        if !entry.file_type().is_file() || (at_the_top && own == OwnGitFile::IsItself) {
            continue;
        }
        match points_at_a_worktrees_folder(entry.path()) {
            Ok(false) => {}
            Ok(true) => {
                let worktree = entry
                    .path()
                    .parent()
                    .map_or_else(|| folder.to_path_buf(), Path::to_path_buf);
                if !going(&worktree) {
                    return Some(WorktreeInside::Marked(worktree));
                }
            }
            Err(error) => {
                unread.get_or_insert_with(|| WorktreeInside::Undecided {
                    path: entry.path().to_path_buf(),
                    reason: error.to_string(),
                });
            }
        }
    }
    unread
}

/// Whether the `.git` file at `path` is a linked worktree's: `gitdir: <path>`
/// naming a folder inside a repository's `worktrees` folder. A submodule's
/// points at the repository's `modules` folder instead, and is part of the
/// folder it lies in.
fn points_at_a_worktrees_folder(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(4096)
        .read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(|gitdir| Path::new(gitdir.trim()))
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .is_some_and(|name| name == "worktrees"))
}

/// A repository inside `folder`: a `.git` entry below its top level (a worktree
/// or clone of anything), or a `.git` directory at it (a whole repository).
/// Walked without following links; a subfolder the walk cannot read refuses
/// rather than being skipped.
fn repository_inside(folder: &Path) -> Option<LeftoverRemovalOutcome> {
    for entry in walkdir::WalkDir::new(folder)
        .follow_links(false)
        .min_depth(1)
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                return Some(LeftoverRemovalOutcome::Unlookable {
                    path: err
                        .path()
                        .map_or_else(|| folder.to_path_buf(), Path::to_path_buf),
                    reason: err
                        .io_error()
                        .map_or_else(|| err.to_string(), ToString::to_string),
                });
            }
        };
        if entry.file_name() == ".git" && (entry.depth() > 1 || entry.file_type().is_dir()) {
            return Some(LeftoverRemovalOutcome::HoldsCheckout {
                path: entry
                    .path()
                    .parent()
                    .map_or_else(|| folder.to_path_buf(), Path::to_path_buf),
            });
        }
    }
    None
}

impl AdmittedLeftoverRemoval {
    /// Say under `key`, the key of the final this deletion ends on, how it
    /// ended when it outlived a folder that stopped answering.
    #[must_use]
    pub fn ending_under(mut self, key: &str) -> Self {
        self.late_key = Some(key.to_string());
        self
    }

    /// Every check that guards deleting a folder that is there, against the
    /// disk and git as they are now. `None` when it may go.
    fn refusal(&self, record: &LeftoverFolderRecord) -> Option<LeftoverRemovalOutcome> {
        let path = Path::new(&record.path);
        let Ok(root) = std::fs::canonicalize(self.paths.worktrees_root.join(&self.project.name))
        else {
            return Some(LeftoverRemovalOutcome::NotManaged);
        };
        match std::fs::canonicalize(path) {
            Ok(canonical) if canonical == path => {}
            _ => return Some(LeftoverRemovalOutcome::Symlink),
        }
        if !path.starts_with(&root) {
            return Some(LeftoverRemovalOutcome::NotManaged);
        }
        if !contained_without_links(&root, path) {
            return Some(LeftoverRemovalOutcome::Symlink);
        }
        let within = match registered_worktrees_within(Path::new(&self.project.path), path) {
            Ok(within) => within,
            Err(reason) => return Some(LeftoverRemovalOutcome::GitUnknown { reason }),
        };
        let folder_key = crate::worktree_ops::path_key(path);
        if within
            .iter()
            .any(|registered| crate::worktree_ops::path_key(registered) == folder_key)
        {
            return Some(LeftoverRemovalOutcome::Registered);
        }
        if let Some(inner) = within.into_iter().next() {
            return Some(LeftoverRemovalOutcome::HoldsCheckout { path: inner });
        }
        // A subfolder dux cannot read is reported as such before anything
        // else: the mount walk reaches the same folder and could only say it
        // cannot tell.
        if let Some(refused) = repository_inside(path) {
            return Some(refused);
        }
        // Deleting the folder walks everything in it, so a mount at or inside
        // it is found before anything there is deleted, the same way every
        // worktree removal finds one.
        if let Err(kept) = crate::agent_folders::mount_inside(path) {
            return Some(LeftoverRemovalOutcome::Mounted {
                prose: git::WorktreeMounted::from_kept(path, &kept).prose(),
            });
        }
        None
    }

    /// The record for the requested path, `None` when there is none.
    fn record(
        &self,
        store: &crate::storage::SessionStore,
    ) -> Result<Option<LeftoverFolderRecord>, String> {
        let Some(requested) = self.requested.to_str() else {
            return Ok(None);
        };
        store
            .load_leftover_folders(&self.project.id)
            .map(|records| records.into_iter().find(|record| record.path == requested))
            .map_err(|e| format!("dux could not read its left-over folders ({e:#})"))
    }

    /// Check, claim, wait, check again, delete. Blocking: worker threads only.
    ///
    /// The checks run again under the claim immediately before the delete.
    /// `remove_dir_all` walks the tree relative to the folder it opened, so what
    /// is left is an ancestor swapped for a link in the gap, which takes a
    /// process of this same user acting against dux: outside dux's single-tenant
    /// trust model, and accepted.
    ///
    /// # Errors
    ///
    /// Fails with the reason when the session database cannot be read.
    pub fn run(self) -> Result<LeftoverRemovalOutcome, String> {
        let requested = self.requested.clone();
        let folders = [requested.clone(), PathBuf::from(&self.project.path)];
        if let Some(folder) =
            crate::folder_wait::unanswered_among(folders.iter().map(PathBuf::as_path)).first()
        {
            return Ok(LeftoverRemovalOutcome::NoAnswer {
                prose: crate::folder_wait::kept_because_silent(&requested, folder),
            });
        }
        let (told, late_key, shown, late_requested) = (
            self.told.clone(),
            self.late_key.clone(),
            crate::home_path::shorten_home(&requested),
            requested.clone(),
        );
        crate::folder_wait::unless_silent(
            &folders,
            move || self.run_while_it_answers(),
            move |outcome| {
                let status = match outcome {
                    Err(crate::folder_wait::Panicked) => crate::engine::StatusUpdate::warning(
                        crate::folder_wait::panicked_after_giving_up(
                            crate::folder_wait::Doing::Deleting,
                            &late_requested,
                        ),
                    ),
                    Ok(Ok(outcome)) => {
                        let report = leftover_removal_report(&shown, &outcome);
                        if report.warning {
                            crate::engine::StatusUpdate::warning(report.message)
                        } else {
                            crate::engine::StatusUpdate::info(report.message)
                        }
                    }
                    Ok(Err(why)) => crate::engine::StatusUpdate::warning(
                        crate::prose::Prose::new()
                            .text("The left-over folder ")
                            .name(shown)
                            .text(" answers again, and dux did not finish deleting it. ")
                            .then(crate::prose::Prose::from(why).into_sentence())
                            .text(" Open the worktree manager to see what is left."),
                    ),
                };
                crate::folder_wait::say_how_it_ended(&told, late_key, status);
            },
        )
        .unwrap_or_else(|folder| {
            Ok(LeftoverRemovalOutcome::NoAnswer {
                prose: crate::folder_wait::gave_up(
                    crate::folder_wait::Doing::Deleting,
                    &requested,
                    &folder,
                ),
            })
        })
    }

    /// [`Self::run`], for as long as the folders answer.
    fn run_while_it_answers(self) -> Result<LeftoverRemovalOutcome, String> {
        let db_path = self.paths.sessions_db_path.clone();
        let store = crate::storage::SessionStore::open_live(&db_path)
            .map_err(|e| format!("dux could not read its left-over folders ({e:#})"))?;
        let Some(record) = self.record(&store)? else {
            return Ok(LeftoverRemovalOutcome::NotLeftover);
        };
        let settle = |branches: &[LeftoverBranchOutcome]| settle(&store, &record, branches);
        match folder_state(&record) {
            FolderState::Present => {}
            FolderState::Gone => {
                let branches = self.branch_fates(&record);
                settle(&branches);
                return Ok(LeftoverRemovalOutcome::FolderAlreadyGone { branches });
            }
            FolderState::Unreadable(reason) => {
                return Ok(LeftoverRemovalOutcome::Unreadable { reason });
            }
        }
        if let Some(refused) = self.refusal(&record) {
            return Ok(refused);
        }
        let lease = match self.ops.announce_removal(&record.path) {
            crate::worktree_ops::RemovalClaim::Lead(lease) => lease,
            crate::worktree_ops::RemovalClaim::Join(_) => {
                return Ok(LeftoverRemovalOutcome::BeingRemoved);
            }
        };
        let none = crate::engine::RemovalProcesses::none();
        let looked = crate::engine::wait_then_last_look_in(
            &lease,
            &record.path,
            self.wait,
            |_| {},
            &[&self.registry],
            crate::engine::RemovalPlace::CreatedFolder,
            || {
                crate::engine::occupant_after_wait(
                    &lease,
                    &self.registry,
                    &self.registry,
                    &none,
                    Some((&db_path, None)),
                )
            },
        );
        if let Err(reason) = looked {
            lease.finish(Err(crate::status_text::StatusText::from(
                reason.prose().clone(),
            )));
            return Ok(LeftoverRemovalOutcome::Busy { reason });
        }
        // Everything again, immediately before the delete.
        let refused = match folder_state(&record) {
            FolderState::Present => self.refusal(&record),
            FolderState::Gone => {
                lease.finish(Err(crate::status_text::StatusText::plain(
                    "the folder was already gone",
                )));
                let branches = self.branch_fates(&record);
                settle(&branches);
                return Ok(LeftoverRemovalOutcome::FolderAlreadyGone { branches });
            }
            FolderState::Unreadable(reason) => Some(LeftoverRemovalOutcome::Unreadable { reason }),
        };
        if let Some(refused) = refused {
            lease.finish(Err(leftover_removal_report(&record.path, &refused).message));
            return Ok(refused);
        }
        if let Err(error) = std::fs::remove_dir_all(&record.path) {
            let (leftovers, more) =
                git::list_leftovers(Path::new(&record.path), git::LEFTOVERS_NAMED);
            lease.finish(Err(crate::status_text::StatusText::plain(
                error.to_string(),
            )));
            return Ok(LeftoverRemovalOutcome::StillThere {
                leftovers,
                more,
                error: error.to_string(),
            });
        }
        let branches = self.branch_fates(&record);
        settle(&branches);
        lease.finish(Ok(crate::engine::RemovedBranches::Kept(
            crate::model::BranchKeptReason::UserDeclined,
        )));
        Ok(LeftoverRemovalOutcome::Removed { branches })
    }

    /// Delete the ticked branches the record kept, each only while it still
    /// points where it did, and say what became of every one; a git that cannot
    /// answer is never read as "gone".
    fn branch_fates(&self, record: &LeftoverFolderRecord) -> Vec<LeftoverBranchOutcome> {
        let repo = Path::new(&self.project.path);
        record
            .branches
            .iter()
            .map(|kept| {
                let fate = if self.delete_branches.contains(&kept.name) {
                    match git::delete_kept_branch(repo, kept) {
                        Ok(KeptBranchDeletion::Deleted) => BranchFate::Deleted,
                        Ok(KeptBranchDeletion::AlreadyGone) => BranchFate::AlreadyGone,
                        Ok(KeptBranchDeletion::Moved) => BranchFate::Moved,
                        Ok(KeptBranchDeletion::Refused { reason }) => {
                            BranchFate::Refused { reason }
                        }
                        Ok(KeptBranchDeletion::Unverifiable) => BranchFate::Unverifiable,
                        Err(err) => BranchFate::CheckFailed {
                            reason: format!("{err:#}"),
                        },
                    }
                } else {
                    match git::resolve_branch_oid(repo, &kept.name) {
                        Ok(Some(_)) => BranchFate::Kept,
                        Ok(None) => BranchFate::AlreadyGone,
                        Err(err) => BranchFate::CheckFailed {
                            reason: format!("{err:#}"),
                        },
                    }
                };
                LeftoverBranchOutcome {
                    name: kept.name.clone(),
                    fate,
                }
            })
            .collect()
    }
}

/// What a delete leaves of a record: it lives while a kept branch still exists,
/// holding only the branches that may still be there, and is forgotten with none.
fn settle(
    store: &crate::storage::SessionStore,
    record: &LeftoverFolderRecord,
    branches: &[LeftoverBranchOutcome],
) {
    let remaining: Vec<KeptBranch> = record
        .branches
        .iter()
        .filter(|kept| {
            branches.iter().any(|branch| {
                branch.name == kept.name
                    && !matches!(branch.fate, BranchFate::Deleted | BranchFate::AlreadyGone)
            })
        })
        .cloned()
        .collect();
    let written = if remaining.is_empty() {
        store.delete_leftover_folder(&record.path, &record.identity)
    } else {
        store.keep_only_leftover_branches(&record.path, &record.identity, &remaining)
    };
    if let Err(err) = written {
        crate::logger::warn(&format!(
            "could not update the left-over folder {}: {err:#}",
            record.path
        ));
    }
}

/// What the engine answered a Delete folder request with.
#[derive(Debug)]
pub enum LeftoverAdmission {
    /// Refused at once, against live state.
    Refused(LeftoverRemovalOutcome),
    /// Admitted: the delete goes ahead on a worker.
    Admitted(Box<AdmittedLeftoverRemoval>),
}

/// Whether a left-over folder is still on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderOnDisk {
    /// The folder that was left behind is there.
    Present,
    /// It was deleted by hand, or something else took its place.
    Gone,
}

/// What left a folder behind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftBy {
    /// An agent's delete.
    Agent,
    /// The worktree manager's own removal of a worktree no agent held.
    Manager,
}

/// What the dialog's box says to do with the kept branches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchChoice {
    /// Delete them.
    Delete,
    /// Keep them.
    Keep,
}

impl LeftoverFolder {
    /// Whether the folder is still on disk.
    pub fn on_disk(&self) -> FolderOnDisk {
        if self.folder_present {
            FolderOnDisk::Present
        } else {
            FolderOnDisk::Gone
        }
    }
}

/// The Delete folder dialog's title, on both surfaces.
pub fn delete_dialog_title(folder: FolderOnDisk, branch_count: usize) -> &'static str {
    match (folder, branch_count) {
        (FolderOnDisk::Present, _) => "Delete the left-over folder?",
        (FolderOnDisk::Gone, 1) => "Delete the kept branch?",
        (FolderOnDisk::Gone, _) => "Delete the kept branches?",
    }
}

/// The Delete folder dialog's body, on both surfaces: what is deleted from
/// disk, and why it was left there.
pub fn delete_dialog_body(path: &str, folder: FolderOnDisk, left_by: LeftBy) -> Prose {
    match (folder, left_by) {
        (FolderOnDisk::Gone, _) => Prose::new()
            .text("The left-over folder at ")
            .name(path)
            .text(" is already gone, so nothing is deleted from disk."),
        (FolderOnDisk::Present, LeftBy::Agent) => Prose::new().name(path).text(
            " and everything in it will be deleted from disk. Something was still writing into \
             it when its agent was deleted; stop it first, or the delete fails again. This \
             cannot be undone: dux has no trash.",
        ),
        (FolderOnDisk::Present, LeftBy::Manager) => Prose::new().name(path).text(
            " and everything in it will be deleted from disk. Something was still writing into \
             it when its worktree was removed; stop it first, or the delete fails again. This \
             cannot be undone: dux has no trash.",
        ),
    }
}

/// What the dialog says becomes of the kept branches, following its box.
pub fn delete_dialog_branch_fate(
    branches: &[&str],
    choice: BranchChoice,
    folder: FolderOnDisk,
) -> Prose {
    let one = branches.len() == 1;
    let mut prose = Prose::new().text(if one { "The branch " } else { "The branches " });
    prose.push_names(branches);
    prose.text(match (choice, folder, one) {
        (BranchChoice::Keep, _, true) => " is kept.",
        (BranchChoice::Keep, _, false) => " are kept.",
        (BranchChoice::Delete, FolderOnDisk::Present, true) => {
            " will be deleted with it, unless it has moved since the folder was left behind."
        }
        (BranchChoice::Delete, FolderOnDisk::Present, false) => {
            " will be deleted with it, unless they have moved since the folder was left behind."
        }
        (BranchChoice::Delete, FolderOnDisk::Gone, true) => {
            " will be deleted, unless it has moved since the folder was left behind."
        }
        (BranchChoice::Delete, FolderOnDisk::Gone, false) => {
            " will be deleted, unless they have moved since the folder was left behind."
        }
    })
}

/// The left-over folder dialog's branch box: every branch a tick deletes, the
/// last joined by "and" and the ones before it by commas.
pub fn branch_checkbox_label_prose(branches: &[&str]) -> Prose {
    let mut prose = Prose::new();
    match branches {
        [] => {}
        [branch] => prose = prose.text("Also delete the branch ").name(*branch),
        _ => {
            prose = prose.text("Also delete the branches ");
            prose.push_names(branches);
        }
    }
    prose
}

/// What a dialog or row says about a kept branch dux will not delete: why,
/// and how to delete it yourself. On both surfaces.
pub fn kept_branch_sentence(name: &str, why: &BranchBlock) -> Prose {
    let command = git::branch_delete_command(name);
    let prose = Prose::new()
        .text("The branch ")
        .name(name)
        .text(" is kept: ");
    match why {
        BranchBlock::NoCommit => prose
            .text(
                "dux has no record of the commit it was on when the folder was left behind. \
                 Delete it yourself with ",
            )
            .name(command)
            .text("."),
        BranchBlock::CheckedOut { path } => prose
            .text("it is checked out in ")
            .name(path)
            .text(". Delete it yourself with ")
            .name(command)
            .text(" once it is not."),
        BranchBlock::Moved => prose
            .text("it has moved since the folder was left behind. Delete it yourself with ")
            .name(command)
            .text("."),
        BranchBlock::Unchecked { reason } => prose
            .text(format!(
                "git could not check it ({reason}). Delete it yourself with "
            ))
            .name(command)
            .text("."),
    }
}

/// What a row says when something is using its folder, on both surfaces.
pub fn in_use_sentence(reason: &str) -> String {
    format!("In use: {reason}. Delete it once that has stopped.")
}

fn logged_warning(
    log_line: &str,
    message: crate::status_text::StatusText,
) -> crate::worktree_manager::RemovalReport {
    crate::logger::warn(log_line);
    crate::worktree_manager::RemovalReport {
        message,
        warning: true,
    }
}

/// What a surface says about a Delete folder request: the sentence, and
/// whether it is a warning. Built once, for both surfaces.
pub fn leftover_removal_report(
    path: &str,
    outcome: &LeftoverRemovalOutcome,
) -> crate::worktree_manager::RemovalReport {
    use crate::worktree_manager::RemovalReport;
    let warning = |message| RemovalReport {
        message,
        warning: true,
    };
    match outcome {
        LeftoverRemovalOutcome::NotManaged => warning(crate::status_text![
            "Nothing was deleted: ",
            n(path),
            " is not inside the folder dux keeps this project's worktrees in."
        ]),
        LeftoverRemovalOutcome::HoldsProjectCheckout => warning(crate::status_text![
            "Nothing was deleted: ",
            n(path),
            " holds this project's own repository."
        ]),
        LeftoverRemovalOutcome::NotLeftover => warning(crate::status_text![
            "Nothing was deleted: dux has no record of a left-over folder at ",
            n(path),
            "; refresh the worktree manager."
        ]),
        LeftoverRemovalOutcome::Unreadable { reason } => logged_warning(
            &format!("left-over folder delete could not read {path}: {reason}"),
            crate::status_text![
                "Nothing was deleted: could not read ",
                n(path),
                ". Check its permissions and try again; dux's log has the details."
            ],
        ),
        LeftoverRemovalOutcome::Symlink => warning(crate::status_text![
            "Nothing was deleted: ",
            n(path),
            " is reached through a symbolic link, and dux deletes only a real folder it made."
        ]),
        LeftoverRemovalOutcome::Mounted { prose } | LeftoverRemovalOutcome::NoAnswer { prose } => {
            warning(crate::status_text::StatusText::from(prose.clone()))
        }
        LeftoverRemovalOutcome::GitUnknown { reason } => logged_warning(
            &format!("left-over folder delete could not ask git about {path}: {reason}"),
            crate::status_text![
                "Nothing was deleted: git could not tell whether ",
                n(path),
                " is or holds a worktree. Check the repository and try again; dux's log has the \
                 details."
            ],
        ),
        LeftoverRemovalOutcome::Registered => warning(crate::status_text![
            "Nothing was deleted: git lists ",
            n(path),
            " as a worktree again; remove it as a worktree instead."
        ]),
        LeftoverRemovalOutcome::HoldsCheckout { path: inner } => warning(crate::status_text![
            "Nothing was deleted: ",
            n(path),
            " holds another checkout at ",
            n(inner.display()),
            "; move it out first."
        ]),
        LeftoverRemovalOutcome::Unlookable {
            path: inner,
            reason,
        } => logged_warning(
            &format!(
                "left-over folder delete could not look inside {} (for {path}): {reason}",
                inner.display()
            ),
            crate::status_text![
                "Nothing was deleted: could not look inside ",
                n(inner.display()),
                ", so dux cannot tell whether another checkout is in ",
                n(path),
                ". Check its permissions and try again; dux's log has the details."
            ],
        ),
        LeftoverRemovalOutcome::BeingRemoved => warning(crate::status_text![
            "Nothing was deleted: ",
            n(path),
            " is already being deleted."
        ]),
        LeftoverRemovalOutcome::Busy { reason } => warning(busy_leftover_message(path, reason)),
        LeftoverRemovalOutcome::StillThere {
            leftovers,
            more,
            error,
        } => logged_warning(
            &format!("left-over folder delete could not empty {path}: {error}"),
            still_there_message(path, leftovers, *more),
        ),
        LeftoverRemovalOutcome::Removed { branches } => branches_report(
            crate::status_text!["Deleted the left-over folder at ", n(path)],
            FolderOnDisk::Present,
            branches,
        ),
        LeftoverRemovalOutcome::FolderAlreadyGone { branches } => branches_report(
            crate::status_text!["The left-over folder at ", n(path), " was already gone"],
            FolderOnDisk::Gone,
            branches,
        ),
    }
}

fn busy_leftover_message(
    path: &str,
    reason: &crate::engine::KeptReason,
) -> crate::status_text::StatusText {
    let mut text = crate::status_text![
        "Nothing was deleted from ",
        n(crate::home_path::shorten_home(Path::new(path))),
        ": ",
        crate::engine::strip_trailing_period(reason.prose())
    ];
    match reason {
        crate::engine::KeptReason::AlreadyInstructs(_)
        | crate::engine::KeptReason::Programs(_)
        | crate::engine::KeptReason::WorktreeInside(_)
        | crate::engine::KeptReason::NotTheOneMade(_)
        | crate::engine::KeptReason::Replaced { .. }
        | crate::engine::KeptReason::FolderGone { .. } => {
            text.push(".");
        }
        crate::engine::KeptReason::NeedsInstruction(_) => {
            text.push(". Try again once it has stopped.");
        }
    }
    text
}

fn still_there_message(
    path: &str,
    leftovers: &[String],
    more: usize,
) -> crate::status_text::StatusText {
    let mut message = crate::status_text!["Could not delete everything in ", n(path)];
    if !leftovers.is_empty() {
        message.push(" (");
        if more > 0 {
            for (index, name) in leftovers.iter().enumerate() {
                if index > 0 {
                    message.push(", ");
                }
                message.push_name(name);
            }
            message.push(format!(" and {more} more"));
        } else {
            let names: Vec<&str> = leftovers.iter().map(String::as_str).collect();
            message.push_names(&names);
        }
        message.push(")");
    }
    message.push(
        ". Stop whatever is still writing there, then delete the folder again; dux's log has the \
         details.",
    );
    message
}

/// `opening`, then what became of each branch: deleted branches finish the
/// opening sentence when the folder was there, and get a sentence of their own
/// when it was already gone.
fn branches_report(
    mut message: crate::status_text::StatusText,
    folder: FolderOnDisk,
    branches: &[LeftoverBranchOutcome],
) -> crate::worktree_manager::RemovalReport {
    let named = |wanted: fn(&BranchFate) -> bool| -> Vec<&str> {
        branches
            .iter()
            .filter(|branch| wanted(&branch.fate))
            .map(|branch| branch.name.as_str())
            .collect()
    };
    let deleted = named(|fate| *fate == BranchFate::Deleted);
    let kept = named(|fate| *fate == BranchFate::Kept);
    let gone = named(|fate| *fate == BranchFate::AlreadyGone);
    let moved = named(|fate| *fate == BranchFate::Moved);
    let plural = |names: &[&str], one: &'static str, many: &'static str| {
        if names.len() == 1 { one } else { many }
    };
    let folder_deleted = folder == FolderOnDisk::Present;
    if deleted.is_empty() || !folder_deleted {
        message.push(".");
    }
    if !deleted.is_empty() {
        message.push(if folder_deleted {
            plural(&deleted, " and its branch ", " and its branches ")
        } else {
            plural(&deleted, " Deleted its branch ", " Deleted its branches ")
        });
        message.push_names(&deleted);
        message.push(".");
    }
    if !kept.is_empty() {
        message.push(plural(&kept, " Kept its branch ", " Kept its branches "));
        message.push_names(&kept);
        message.push(", as you chose.");
    }
    if !gone.is_empty() {
        message.push(plural(&gone, " Branch ", " Branches "));
        message.push_names(&gone);
        message.push(plural(&gone, " was already gone.", " were already gone."));
    }
    if !moved.is_empty() {
        message.push(plural(&moved, " Branch ", " Branches "));
        message.push_names(&moved);
        message.push(plural(
            &moved,
            " changed since the folder was left behind, so it was kept.",
            " changed since the folder was left behind, so they were kept.",
        ));
    }
    let mut warning = !moved.is_empty();
    for branch in branches {
        match &branch.fate {
            BranchFate::Refused { reason } => {
                warning = true;
                message.push(" ");
                message.push(git::branch_refusal_note(&branch.name, reason));
            }
            BranchFate::CheckFailed { reason } => {
                warning = true;
                message.push(crate::status_text![
                    " Git could not check branch ",
                    n(branch.name),
                    format!(" ({reason}), so it was kept; try again later.")
                ]);
            }
            BranchFate::Unverifiable => {
                warning = true;
                message.push(crate::status_text![
                    " Branch ",
                    n(branch.name),
                    " was kept: dux has no record of the commit it was on when the folder was \
                     left behind, so it cannot tell whether it changed since. Delete it yourself \
                     with ",
                    n(git::branch_delete_command(&branch.name)),
                    " if you are sure."
                ]);
            }
            _ => {}
        }
    }
    crate::worktree_manager::RemovalReport { message, warning }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Engine;
    use crate::engine::test_support::{sample_project, sample_session, test_engine};
    use crate::test_scratch::ScratchDir;

    /// A look at a recorded folder that does not answer gives up within its limit, saying it
    /// could not read it, while one that answers says whether it is the folder recorded.
    #[test]
    fn a_look_at_a_recorded_folder_that_does_not_answer_is_unread_within_its_limit() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("kept");
        std::fs::create_dir(&folder).unwrap();
        let identity = folder_identity(&folder).unwrap();
        let limit = std::time::Duration::from_millis(300);
        assert_eq!(
            recorded_folder_within(&folder, identity, limit),
            RecordedFolder::Same
        );

        let silenced = crate::folder_wait::silence(&folder);
        let asked = std::time::Instant::now();
        let silent = recorded_folder_within(&folder, identity, limit);
        let waited = asked.elapsed();
        drop(silenced);

        assert_eq!(silent, RecordedFolder::Unread);
        assert!(waited < std::time::Duration::from_secs(2), "{waited:?}");
    }

    /// A device number is handed out when a filesystem is mounted and can change at a remount,
    /// so it does not tell one folder from another: the same inode and birth time on another
    /// device is the same folder.
    #[test]
    fn another_device_number_is_the_same_folder() {
        let recorded = FolderIdentity {
            dev: 7,
            ino: 42,
            birth_ns: Some(5),
        };
        let remounted = FolderIdentity {
            dev: 8,
            ..recorded
        };
        assert!(recorded.is(&remounted), "the same folder after a remount");
        assert!(
            !recorded.is(&FolderIdentity {
                ino: 43,
                ..remounted
            }),
            "another inode"
        );
        assert!(
            !recorded.is(&FolderIdentity {
                birth_ns: Some(6),
                ..remounted
            }),
            "another birth time"
        );
    }

    /// A birth time one side lacks is no sign of another folder: the inode both sides have
    /// decides, and two birth times decide only when both are there.
    #[test]
    fn a_birth_time_one_side_lacks_leaves_the_inode_to_decide() {
        let at = |birth_ns| FolderIdentity {
            dev: 7,
            ino: 42,
            birth_ns,
        };
        assert!(
            at(Some(5)).is(&at(None)),
            "the filesystem reports no birth time now"
        );
        assert!(at(None).is(&at(Some(5))), "it reported none when recorded");
        assert!(!at(Some(5)).is(&at(Some(6))), "two birth times that differ");
        let other = FolderIdentity {
            ino: 43,
            ..at(None)
        };
        assert!(!at(Some(5)).is(&other), "another inode");
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = crate::test_git::fixture_git()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A repository at `at` with one commit.
    fn repository(at: &Path) {
        std::fs::create_dir_all(at).unwrap();
        git(at, &["init", "--initial-branch=main"]);
        git(
            at,
            &[
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "commit",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
    }

    /// A worktree inside a folder is found whoever's repository it is: by
    /// git's list of the repository asked about, by its `.git` file for any
    /// other or when the repository is gone. The folder's own `.git` file is
    /// the folder itself when it is the worktree being removed, and a
    /// submodule's `.git` file is part of the folder.
    #[test]
    fn a_worktree_inside_is_found_by_git_or_by_its_git_file() {
        let tmp = ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let (repo, other) = (root.join("repo"), root.join("other"));
        repository(&repo);
        repository(&other);
        let folder = root.join("wt");
        git(
            &repo,
            &["worktree", "add", "-b", "wt", folder.to_str().unwrap()],
        );
        assert_eq!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsItself),
            None
        );
        assert!(matches!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsInside),
            Some(WorktreeInside::Marked(found)) if found == folder
        ));

        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
        assert_eq!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsItself),
            None
        );

        let theirs = folder.join("vendor/theirs");
        git(
            &other,
            &["worktree", "add", "-b", "theirs", theirs.to_str().unwrap()],
        );
        assert_eq!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsItself),
            Some(WorktreeInside::Marked(theirs.clone()))
        );
        std::fs::remove_dir_all(&theirs).unwrap();

        let mine = folder.join("mine");
        git(
            &repo,
            &["worktree", "add", "-b", "mine", mine.to_str().unwrap()],
        );
        assert_eq!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsItself),
            Some(WorktreeInside::Listed(mine.clone()))
        );
        let gone = root.join("gone");
        std::fs::rename(&repo, &gone).unwrap();
        assert_eq!(
            worktree_inside(&folder, Some(&repo), OwnGitFile::IsItself),
            Some(WorktreeInside::Marked(mine))
        );
    }

    /// A subfolder dux cannot read leaves it unable to tell; a worktree it can
    /// see elsewhere still answers.
    #[test]
    fn a_folder_dux_cannot_read_through_is_undecided_unless_a_worktree_is_seen() {
        use std::os::unix::fs::PermissionsExt as _;
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: root reads every folder");
            return;
        }
        let tmp = ScratchDir::new();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let folder = root.join("folder");
        let closed = folder.join("closed");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let undecided = worktree_inside(&folder, None, OwnGitFile::IsInside);
        let repo = root.join("repo");
        repository(&repo);
        let seen = folder.join("seen");
        git(
            &repo,
            &["worktree", "add", "-b", "seen", seen.to_str().unwrap()],
        );
        let decided = worktree_inside(&folder, None, OwnGitFile::IsInside);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(
            matches!(&undecided, Some(WorktreeInside::Undecided { path, .. }) if *path == closed),
            "{undecided:?}"
        );
        assert_eq!(decided, Some(WorktreeInside::Marked(seen)));
    }

    struct Fixture {
        engine: Engine,
        _tmp: ScratchDir,
        repo: PathBuf,
        folder: PathBuf,
    }

    /// A project whose dux worktree `wt` on `feat` (born on `feat-old`) git
    /// let go of while something was writing into it: the folder is left,
    /// with `.astro/state` in it, and recorded as the agent delete records it.
    fn fixture() -> Fixture {
        let (mut engine, tmp) = test_engine();
        let repo = std::fs::canonicalize(tmp.path()).unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]);
        git(&repo, &["config", "user.name", "dux test"]);
        git(&repo, &["config", "user.email", "dux-test@example.invalid"]);
        git(&repo, &["commit", "--allow-empty", "-m", "init"]);
        git(&repo, &["branch", "feat-old"]);
        let project = sample_project("p1", repo.to_str().unwrap());
        let root = engine.paths.worktrees_root.join(&project.name);
        std::fs::create_dir_all(&root).unwrap();
        let folder = std::fs::canonicalize(&root).unwrap().join("wt");
        git(
            &repo,
            &["worktree", "add", "-b", "feat", folder.to_str().unwrap()],
        );
        git(
            &repo,
            &["worktree", "remove", "--force", folder.to_str().unwrap()],
        );
        std::fs::create_dir_all(folder.join(".astro")).unwrap();
        std::fs::write(folder.join(".astro/state"), "x").unwrap();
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
        engine.projects.push(project);
        let err = git::remove_worktree(&repo, &folder, "feat", Some("feat-old"))
            .expect_err("git no longer lists the folder");
        let err = record_if_leftover(
            &engine.paths.sessions_db_path,
            &repo,
            "p1",
            Some(BranchProvenance::CreatedByDux),
            err,
        );
        let leftover = err
            .downcast_ref::<git::LeftoverWorktreeFolder>()
            .expect("a left-over folder");
        assert!(leftover.in_manager, "recorded: {leftover}");
        Fixture {
            engine,
            _tmp: tmp,
            repo,
            folder,
        }
    }

    fn delete(fx: &Fixture, branches: &[&str]) -> LeftoverRemovalOutcome {
        match fx
            .engine
            .admit_leftover_removal(
                "p1",
                &fx.folder,
                branches.iter().map(|b| (*b).to_string()).collect(),
            )
            .expect("a known project")
        {
            LeftoverAdmission::Refused(outcome) => outcome,
            LeftoverAdmission::Admitted(ticket) => ticket.run().expect("the delete answers"),
        }
    }

    /// The person deletes a left-over folder whose project's drive is dead:
    /// the delete ends at once, deletes nothing, and says which folder did not
    /// answer and what to do.
    #[test]
    fn a_leftover_delete_beside_a_dead_drive_ends_and_deletes_nothing() {
        let fx = fixture();
        let silenced = crate::folder_wait::silence(&fx.repo);
        let _waiting = crate::folder_wait::look(&fx.repo);
        silenced.pass_the_wait();
        let began = std::time::Instant::now();
        let outcome = delete(&fx, &["feat"]);
        drop(silenced);
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
        let said = match outcome {
            LeftoverRemovalOutcome::NoAnswer { prose } => prose.plain(),
            LeftoverRemovalOutcome::Busy { reason } => reason.prose().plain(),
            other => panic!("{other:?}"),
        };
        assert!(said.contains("did not answer"), "{said}");
        assert!(said.contains("network share"), "{said}");
        assert!(fx.folder.join(".astro").exists());
    }

    /// git hangs on the project's repository while a left-over folder is
    /// deleted, as when its drive dies half way, and the drive then stays
    /// silent: the delete ends with the sentence about the drive, and once the
    /// drive answers again how it ended replaces that under the delete's key.
    #[test]
    fn a_leftover_delete_whose_drive_dies_half_way_says_later_how_it_ended() {
        let fx = fixture();
        let mut hangs = crate::folder_wait::GitHangs::at(&fx.repo);
        let LeftoverAdmission::Admitted(ticket) = fx
            .engine
            .admit_leftover_removal("p1", &fx.folder, vec!["feat".to_string()])
            .expect("a known project")
        else {
            panic!("the delete is admitted");
        };
        let ticket = ticket.ending_under("op-leftover");
        let run = std::thread::spawn(move || ticket.run());
        // The delete reaches git, which hangs, before the drive goes silent.
        hangs.wait_for_git();
        let dead = crate::folder_wait::silence(&fx.repo);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !run.is_finished() {
            dead.pass_the_wait();
            assert!(
                std::time::Instant::now() < deadline,
                "the delete stayed busy"
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let outcome = run.join().expect("the delete ends").expect("it answers");
        drop((dead, hangs));
        let LeftoverRemovalOutcome::NoAnswer { prose } = outcome else {
            panic!("{outcome:?}");
        };
        let said = prose.plain();
        assert!(
            said.contains("stopped answering while dux was deleting"),
            "{said}"
        );
        let late = loop {
            if let crate::worker::WorkerEvent::PollerStatus(status) = fx
                .engine
                .worker_rx
                .recv_timeout(std::time::Duration::from_secs(15))
                .expect("the delete says how it ended")
            {
                break status;
            }
        };
        assert_eq!(late.key.as_deref(), Some("op-leftover"), "{}", late.message);
        assert!(!fx.folder.exists(), "{}", late.message);
    }

    fn listed(fx: &Fixture) -> Vec<LeftoverFolder> {
        list_leftover_folders(
            &fx.engine.projects[0],
            &fx.engine.paths,
            &fx.engine.removal_coordination.ops,
            &[],
        )
    }

    fn report(fx: &Fixture, outcome: &LeftoverRemovalOutcome) -> String {
        leftover_removal_report(fx.folder.to_str().unwrap(), outcome)
            .message
            .to_string()
    }

    #[test]
    fn deleting_the_folder_deletes_only_the_ticked_branch_and_keeps_the_record_for_the_other() {
        let fx = fixture();
        assert_eq!(listed(&fx)[0].branches, ["feat", "feat-old"]);
        let outcome = delete(&fx, &["feat"]);
        assert!(!fx.folder.exists());
        assert!(!exists(&fx, "feat"));
        assert!(exists(&fx, "feat-old"));
        assert_eq!(
            report(&fx, &outcome),
            format!(
                "Deleted the left-over folder at {} and its branch feat. Kept its branch \
                 feat-old, as you chose.",
                fx.folder.display()
            )
        );
        // The branch kept by choice is still something to do: the row stays,
        // about it alone, until it is gone too.
        let rows = listed(&fx);
        assert!(!rows[0].folder_present);
        assert_eq!(rows[0].branches, ["feat-old"]);
        git(&fx.repo, &["branch", "-D", "feat-old"]);
        assert_eq!(listed(&fx), []);
    }

    /// A folder holding branches of different origins lists each branch with
    /// its own, beside the one the delete dialog defaults its box from.
    #[test]
    fn each_deletable_branch_is_listed_with_its_own_origin() {
        let fx = fixture();
        let store = &fx.engine.session_store;
        let mut record = store.load_leftover_folders("p1").unwrap().remove(0);
        for kept in &mut record.branches {
            if kept.name == "feat-old" {
                kept.provenance = None;
            }
        }
        store.record_leftover_folder(&record).unwrap();

        let listed_with_origins = list_leftover_folders_with_origins(
            &fx.engine.projects[0],
            &fx.engine.paths,
            &fx.engine.removal_coordination.ops,
            &[],
        );
        assert_eq!(listed_with_origins[0].folder.branches, ["feat", "feat-old"]);
        assert_eq!(
            listed_with_origins[0].branch_origins,
            [Some(BranchProvenance::CreatedByDux), None]
        );
        assert_eq!(listed_with_origins[0].folder, listed(&fx)[0]);
    }

    /// Each branch is reported for what happened to it: one deleted, one
    /// that moved since the folder was left behind kept and said so.
    #[test]
    fn a_mixed_outcome_names_each_branch_for_what_happened_to_it() {
        let fx = fixture();
        git(&fx.repo, &["commit", "--allow-empty", "-m", "later"]);
        git(&fx.repo, &["branch", "-f", "feat-old", "HEAD"]);
        let outcome = delete(&fx, &["feat", "feat-old"]);
        assert!(exists(&fx, "feat-old"));
        let message = report(&fx, &outcome);
        assert_eq!(
            message,
            format!(
                "Deleted the left-over folder at {} and its branch feat. Branch feat-old \
                 changed since the folder was left behind, so it was kept.",
                fx.folder.display()
            )
        );
        assert!(
            leftover_removal_report(fx.folder.to_str().unwrap(), &outcome).warning,
            "a branch that was not deleted as asked is a warning"
        );
    }

    #[test]
    fn a_folder_that_will_not_go_is_reported_with_what_is_left_and_stays_listed() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: root can empty a directory with no write permission");
            return;
        }
        let fx = fixture();
        let held = fx.folder.join(".astro");
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = delete(&fx, &["feat"]);
        std::fs::set_permissions(&held, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(&outcome, LeftoverRemovalOutcome::StillThere { leftovers, .. }
                if leftovers == &[".astro/state".to_string()]),
            "{outcome:?}"
        );
        assert!(exists(&fx, "feat"));
        assert_eq!(listed(&fx).len(), 1);
    }

    /// A left-over folder with another filesystem mounted inside it is never
    /// emptied, and the sentence names the mount and says to unmount it.
    #[test]
    fn a_leftover_folder_with_a_mount_inside_it_is_never_deleted() {
        let fx = fixture();
        std::fs::create_dir_all(fx.folder.join("deep/mnt")).unwrap();
        std::fs::write(fx.folder.join("deep/mnt/theirs.txt"), "keep").unwrap();
        let outcome = {
            let _mounted = crate::agent_folders::mounted_at(&["deep/mnt"]);
            let admitted = fx
                .engine
                .admit_leftover_removal("p1", &fx.folder, vec!["feat".to_string()])
                .expect("a known project");
            let LeftoverAdmission::Admitted(ticket) = admitted else {
                panic!("a free folder is admitted");
            };
            ticket.run_while_it_answers().expect("the delete answers")
        };
        assert!(
            matches!(outcome, LeftoverRemovalOutcome::Mounted { .. }),
            "{outcome:?}"
        );
        let message = report(&fx, &outcome);
        assert!(
            message.contains(&fx.folder.join("deep/mnt").display().to_string()),
            "{message}"
        );
        assert!(
            message.contains("another filesystem is mounted inside it"),
            "{message}"
        );
        assert!(message.contains("Unmount it and try again"), "{message}");
        assert!(fx.folder.join("deep/mnt/theirs.txt").exists(), "{message}");
        assert!(exists(&fx, "feat"), "the branch is kept too");
        assert_eq!(listed(&fx).len(), 1, "the record stays");
    }

    #[test]
    fn a_folder_outside_the_projects_worktrees_root_is_refused() {
        let fx = fixture();
        let outside = fx.repo.parent().unwrap().join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        let outcome = fx
            .engine
            .admit_leftover_removal("p1", &outside, Vec::new())
            .unwrap();
        assert!(matches!(
            outcome,
            LeftoverAdmission::Refused(LeftoverRemovalOutcome::NotManaged)
        ));
        assert!(outside.exists());
    }

    fn exists(fx: &Fixture, branch: &str) -> bool {
        git::resolve_branch_oid(&fx.repo, branch)
            .expect("git answers")
            .is_some()
    }

    fn fates(outcome: &LeftoverRemovalOutcome) -> Vec<(String, BranchFate)> {
        match outcome {
            LeftoverRemovalOutcome::Removed { branches }
            | LeftoverRemovalOutcome::FolderAlreadyGone { branches } => branches
                .iter()
                .map(|branch| (branch.name.clone(), branch.fate.clone()))
                .collect(),
            other => panic!("not a delete that went ahead: {other:?}"),
        }
    }

    /// A link at the path is not the folder that was left behind: the folder
    /// counts as gone, the link and its target are never deleted, and the
    /// ticked branch still goes.
    #[test]
    fn a_link_at_the_folders_path_counts_as_the_folder_gone_and_its_target_is_kept() {
        let fx = fixture();
        let target = fx.repo.parent().unwrap().join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep"), "x").unwrap();
        std::fs::rename(&fx.folder, fx.folder.with_extension("away")).unwrap();
        std::os::unix::fs::symlink(&target, &fx.folder).unwrap();
        let outcome = delete(&fx, &["feat"]);
        assert!(matches!(
            outcome,
            LeftoverRemovalOutcome::FolderAlreadyGone { .. }
        ));
        assert!(target.join("keep").exists());
        assert!(std::fs::symlink_metadata(&fx.folder).is_ok());
        assert!(!exists(&fx, "feat"));
    }

    /// The folder deleted and a new one made at the same path (which may
    /// reuse the inode): it is a different folder, never deleted, and the
    /// listing shows the record as a folder already removed with its branches.
    #[test]
    fn a_new_directory_at_the_path_is_never_deleted() {
        let fx = fixture();
        std::fs::remove_dir_all(&fx.folder).unwrap();
        std::fs::create_dir(&fx.folder).unwrap();
        std::fs::write(fx.folder.join("new"), "x").unwrap();
        let rows = listed(&fx);
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].folder_present);
        let outcome = delete(&fx, &[]);
        assert!(matches!(
            outcome,
            LeftoverRemovalOutcome::FolderAlreadyGone { .. }
        ));
        assert!(fx.folder.join("new").exists());
        assert!(exists(&fx, "feat"));
    }

    /// A folder deleted by hand while its branches are kept stays listed, so
    /// the branches the message promised the manager would delete can still
    /// be deleted; the delete takes only the ticked ones and forgets it.
    #[test]
    fn a_folder_removed_by_hand_stays_listed_for_its_kept_branches() {
        let fx = fixture();
        std::fs::remove_dir_all(&fx.folder).unwrap();
        let rows = listed(&fx);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert!(!rows[0].folder_present);
        let outcome = delete(&fx, &["feat"]);
        assert_eq!(
            fates(&outcome),
            [
                ("feat".to_string(), BranchFate::Deleted),
                ("feat-old".to_string(), BranchFate::Kept),
            ]
        );
        assert!(!exists(&fx, "feat"));
        assert!(exists(&fx, "feat-old"));
        assert_eq!(
            report(&fx, &outcome),
            format!(
                "The left-over folder at {} was already gone. Deleted its branch feat. Kept \
                 its branch feat-old, as you chose.",
                fx.folder.display()
            )
        );
        // The branch kept by choice is still something to do: the row stays,
        // about it alone, until it is gone too.
        let rows = listed(&fx);
        assert!(!rows[0].folder_present);
        assert_eq!(rows[0].branches, ["feat-old"]);
        git(&fx.repo, &["branch", "-D", "feat-old"]);
        assert_eq!(listed(&fx), []);
    }

    #[test]
    fn a_folder_gone_with_none_of_its_branches_left_is_forgotten() {
        let fx = fixture();
        std::fs::remove_dir_all(&fx.folder).unwrap();
        git(&fx.repo, &["branch", "-D", "feat", "feat-old"]);
        assert_eq!(listed(&fx), []);
        let store =
            crate::storage::SessionStore::open_live(&fx.engine.paths.sessions_db_path).unwrap();
        assert_eq!(store.load_leftover_folders("p1").unwrap(), []);
    }

    /// A git that cannot be asked about a branch never reads as "already
    /// gone": each branch says it could not be checked, and the record stays
    /// for a later try.
    #[test]
    fn a_branch_git_cannot_check_is_kept_and_said_so() {
        let mut fx = fixture();
        std::fs::remove_dir_all(&fx.folder).unwrap();
        let not_a_repo = fx.repo.parent().unwrap().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).unwrap();
        assert!(git::resolve_branch_oid(&not_a_repo, "feat").is_err());
        fx.engine.projects[0].path = not_a_repo.to_string_lossy().into_owned();
        let outcome = delete(&fx, &["feat"]);
        assert!(
            fates(&outcome)
                .iter()
                .all(|(_, fate)| matches!(fate, BranchFate::CheckFailed { .. })),
            "{outcome:?}"
        );
        assert!(report(&fx, &outcome).contains("could not check"));
        let store =
            crate::storage::SessionStore::open_live(&fx.engine.paths.sessions_db_path).unwrap();
        assert_eq!(store.load_leftover_folders("p1").unwrap().len(), 1);
    }

    /// A branch recorded with no commit (git could not be asked when the
    /// folder was left behind) is never deleted: compare-and-delete needs one.
    #[test]
    fn a_branch_recorded_without_a_commit_is_never_deleted() {
        let fx = fixture();
        let unverifiable = KeptBranch {
            name: "feat".to_string(),
            oid: None,
            provenance: None,
        };
        assert_eq!(
            git::delete_kept_branch(&fx.repo, &unverifiable).unwrap(),
            KeptBranchDeletion::Unverifiable
        );
        assert!(exists(&fx, "feat"));
    }

    #[test]
    fn a_folder_reached_through_a_swapped_ancestor_link_is_refused() {
        let fx = fixture();
        let root = fx.folder.parent().unwrap().to_path_buf();
        let real = root.with_extension("real");
        std::fs::rename(&root, &real).unwrap();
        std::os::unix::fs::symlink(&real, &root).unwrap();
        assert_eq!(delete(&fx, &["feat"]), LeftoverRemovalOutcome::Symlink);
        assert!(real.join("wt/.astro/state").exists());
        assert!(exists(&fx, "feat"));
    }

    #[test]
    /// git's own list is asked, not only the disk: the nested worktree's
    /// `.git` file is gone, so only the listing can see it.
    fn a_folder_holding_another_worktree_of_the_repository_is_refused() {
        let fx = fixture();
        let inner = fx.folder.join("inner");
        git(
            &fx.repo,
            &["worktree", "add", "-b", "inner", inner.to_str().unwrap()],
        );
        std::fs::remove_file(inner.join(".git")).unwrap();
        assert_eq!(
            delete(&fx, &[]),
            LeftoverRemovalOutcome::HoldsCheckout {
                path: inner.clone()
            }
        );
        assert!(inner.exists());
    }

    #[test]
    fn a_folder_with_a_subfolder_dux_cannot_read_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        if rustix::process::geteuid().is_root() {
            eprintln!("SKIPPED: root reads every folder");
            return;
        }
        let fx = fixture();
        let closed = fx.folder.join("closed");
        std::fs::create_dir(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let outcome = delete(&fx, &[]);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(&outcome, LeftoverRemovalOutcome::Unlookable { path, .. } if *path == closed),
            "{outcome:?}"
        );
        assert!(report(&fx, &outcome).contains("could not look inside"));
        assert!(fx.folder.exists());
    }

    /// A branch the delete could not remove keeps the record: there is still
    /// something to do with it, so the manager keeps listing it.
    #[test]
    fn a_kept_branch_a_delete_could_not_remove_keeps_the_record() {
        let fx = fixture();
        let elsewhere = fx.repo.parent().unwrap().join("elsewhere");
        git(
            &fx.repo,
            &["worktree", "add", elsewhere.to_str().unwrap(), "feat"],
        );
        let before = listed(&fx);
        assert_eq!(before[0].branches, ["feat-old"]);
        assert!(matches!(
            before[0].undeletable[0].why,
            BranchBlock::CheckedOut { .. }
        ));
        let outcome = delete(&fx, &["feat", "feat-old"]);
        assert!(!fx.folder.exists());
        assert_eq!(
            fates(&outcome)
                .into_iter()
                .map(|(name, fate)| (name, matches!(fate, BranchFate::Refused { .. })))
                .collect::<Vec<_>>(),
            [("feat".to_string(), true), ("feat-old".to_string(), false)]
        );
        let after = listed(&fx);
        assert_eq!(after.len(), 1, "{after:?}");
        assert!(!after[0].folder_present);
        assert_eq!(after[0].branches, Vec::<String>::new());
        assert_eq!(after[0].undeletable[0].name, "feat");
        assert!(
            !after[0].offers_delete(),
            "nothing a delete could do is left"
        );
        git(
            &fx.repo,
            &["worktree", "remove", "--force", elsewhere.to_str().unwrap()],
        );
        git(&fx.repo, &["branch", "-D", "feat"]);
        assert_eq!(listed(&fx), []);
    }

    #[test]
    fn a_kept_branch_that_moved_is_listed_as_kept_with_why() {
        let fx = fixture();
        git(&fx.repo, &["commit", "--allow-empty", "-m", "later"]);
        git(&fx.repo, &["branch", "-f", "feat-old", "HEAD"]);
        let rows = listed(&fx);
        assert_eq!(rows[0].branches, ["feat"]);
        assert_eq!(
            rows[0].undeletable,
            [UndeletableBranch {
                name: "feat-old".to_string(),
                why: BranchBlock::Moved,
            }]
        );
    }

    /// Recording a path again keeps the earlier record's branches that are
    /// still there, each with its own provenance, beside the new ones.
    #[test]
    fn recording_a_path_again_keeps_the_earlier_branches_still_there() {
        let fx = fixture();
        git(&fx.repo, &["branch", "-D", "feat-old"]);
        git(&fx.repo, &["branch", "again"]);
        let head = git::resolve_branch_oid(&fx.repo, "again").unwrap();
        let mut leftover = git::LeftoverWorktreeFolder {
            path: fx.folder.clone(),
            leftovers: Vec::new(),
            more: 0,
            git_error: String::new(),
            kept_branches: vec![KeptBranch {
                name: "again".to_string(),
                oid: head,
                provenance: None,
            }],
            gone_branches: Vec::new(),
            unchecked_branches: Vec::new(),
            in_manager: false,
        };
        record_leftover(
            &fx.engine.paths.sessions_db_path,
            &fx.repo,
            "p1",
            Some(BranchProvenance::AttachedExisting),
            &mut leftover,
        );
        assert!(leftover.in_manager);
        let store =
            crate::storage::SessionStore::open_live(&fx.engine.paths.sessions_db_path).unwrap();
        let record = store.load_leftover_folders("p1").unwrap().remove(0);
        assert_eq!(
            record
                .branches
                .iter()
                .map(|kept| (kept.name.as_str(), kept.provenance))
                .collect::<Vec<_>>(),
            [
                ("again", Some(BranchProvenance::AttachedExisting)),
                ("feat", Some(BranchProvenance::CreatedByDux)),
            ]
        );
    }

    #[test]
    fn a_folder_holding_another_repository_is_refused() {
        let fx = fixture();
        let clone = fx.folder.join("vendor/lib");
        std::fs::create_dir_all(&clone).unwrap();
        git(&clone, &["init", "-b", "main"]);
        let outcome = delete(&fx, &[]);
        assert!(
            matches!(outcome, LeftoverRemovalOutcome::HoldsCheckout { .. }),
            "{outcome:?}"
        );
        assert!(report(&fx, &outcome).contains("vendor/lib"));
        assert!(clone.join(".git").exists());
    }

    #[test]
    fn a_folder_holding_the_projects_own_checkout_says_so() {
        let mut fx = fixture();
        let root = fx.engine.paths.worktrees_root.join("p2-name");
        let holder = root.join("holder");
        std::fs::create_dir_all(holder.join("repo")).unwrap();
        fx.engine
            .projects
            .push(sample_project("p2", holder.join("repo").to_str().unwrap()));
        let outcome = match fx
            .engine
            .admit_leftover_removal("p2", &holder, Vec::new())
            .unwrap()
        {
            LeftoverAdmission::Refused(outcome) => outcome,
            LeftoverAdmission::Admitted(_) => panic!("admitted"),
        };
        assert_eq!(outcome, LeftoverRemovalOutcome::HoldsProjectCheckout);
        let said = leftover_removal_report(holder.to_str().unwrap(), &outcome)
            .message
            .to_string();
        assert!(
            said.contains("holds this project's own repository"),
            "{said}"
        );
    }

    #[test]
    fn a_folder_a_terminal_is_open_in_is_refused() {
        let mut fx = fixture();
        let client = crate::pty::PtyClient::spawn_with_env(
            "cat",
            &[],
            &fx.folder.join(".astro"),
            24,
            80,
            1000,
            &[],
        )
        .expect("spawn cat");
        fx.engine.companion_terminals.insert(
            "term-1".to_string(),
            crate::model::CompanionTerminal {
                owner: crate::model::TerminalOwner::Standalone,
                label: "shell".to_string(),
                foreground_cmd: None,
                client,
                sort_order: 1,
                created_at: chrono::Utc::now(),
            },
        );
        assert!(matches!(
            delete(&fx, &[]),
            LeftoverRemovalOutcome::Busy { .. }
        ));
        assert!(fx.folder.exists());
    }

    #[test]
    fn a_folder_a_standalone_agent_works_in_is_refused() {
        let mut fx = fixture();
        fx.engine
            .sessions
            .push(crate::engine::test_support::sample_standalone_session(
                "s3",
                fx.folder.join(".astro").to_str().unwrap(),
            ));
        assert!(matches!(
            delete(&fx, &[]),
            LeftoverRemovalOutcome::Busy { .. }
        ));
        assert!(fx.folder.exists());
    }

    #[test]
    fn a_folder_git_lists_as_a_worktree_again_is_refused() {
        let fx = fixture();
        std::fs::remove_dir_all(fx.folder.join(".astro")).unwrap();
        // git adds a worktree into an existing empty directory, the same one.
        git(
            &fx.repo,
            &[
                "worktree",
                "add",
                "-b",
                "again",
                fx.folder.to_str().unwrap(),
            ],
        );
        assert_eq!(delete(&fx, &[]), LeftoverRemovalOutcome::Registered);
        assert!(fx.folder.join(".git").exists());
    }

    #[test]
    fn a_git_that_cannot_answer_refuses_rather_than_deletes() {
        let mut fx = fixture();
        let not_a_repo = fx.repo.parent().unwrap().join("not-a-repo");
        std::fs::create_dir_all(&not_a_repo).unwrap();
        fx.engine.projects[0].path = not_a_repo.to_string_lossy().into_owned();
        assert!(matches!(
            delete(&fx, &[]),
            LeftoverRemovalOutcome::GitUnknown { .. }
        ));
        assert!(fx.folder.exists());
    }

    #[test]
    fn a_folder_an_agent_works_in_is_refused() {
        let mut fx = fixture();
        let mut session = sample_session("s2", "p1", "other");
        session.workspace.as_managed_mut().unwrap().worktree_path =
            fx.folder.to_string_lossy().into_owned();
        fx.engine.sessions.push(session);
        assert!(matches!(
            delete(&fx, &[]),
            LeftoverRemovalOutcome::Busy { .. }
        ));
        assert!(fx.folder.exists());
    }

    #[test]
    fn busy_leftover_refusal_keeps_occupant_name_and_folder_as_chips() {
        use crate::prose::ProseSegment;
        let mut fx = fixture();
        let mut standalone = crate::engine::test_support::sample_standalone_session(
            "s3",
            fx.folder.to_str().unwrap(),
        );
        standalone.title = Some("solo".to_string());
        fx.engine.sessions.push(standalone);

        let outcome = delete(&fx, &[]);
        assert!(
            matches!(outcome, LeftoverRemovalOutcome::Busy { .. }),
            "expected Busy, got {outcome:?}"
        );
        let path = fx.folder.to_string_lossy().into_owned();
        let short = crate::home_path::shorten_home(&fx.folder);
        let report = leftover_removal_report(&path, &outcome);
        let segments = report
            .message
            .segments()
            .expect("busy leftover refusal must carry prose segments");
        assert!(
            segments.contains(&ProseSegment::Name {
                name: short.clone(),
                quoted: false,
            }),
            "folder must be a chip segment: {segments:?}"
        );
        assert!(
            segments.contains(&ProseSegment::Name {
                name: "solo".into(),
                quoted: true,
            }),
            "occupant name must be a chip segment: {segments:?}"
        );
        let plain = report.message.message();
        assert_eq!(plain.matches(&short).count(), 1, "{plain}");
        assert!(
            !plain.contains("Try again once it has stopped"),
            "standalone agent occupant already instructs: {plain}"
        );

        let process_outcome = LeftoverRemovalOutcome::Busy {
            reason: crate::engine::KeptReason::NeedsInstruction("a terminal open in it".into()),
        };
        let process_report = leftover_removal_report(&path, &process_outcome);
        assert!(
            process_report
                .message
                .message()
                .contains("Try again once it has stopped."),
            "process occupant needs stop instruction: {}",
            process_report.message
        );
    }

    #[test]
    fn a_record_is_written_only_while_its_project_exists() {
        let fx = fixture();
        let store =
            crate::storage::SessionStore::open_live(&fx.engine.paths.sessions_db_path).unwrap();
        store.remove_project_records("p1").unwrap();
        assert_eq!(store.load_leftover_folders("p1").unwrap(), []);
        let identity = folder_identity(&fx.folder).unwrap().unwrap();
        let written = store
            .record_leftover_folder(&LeftoverFolderRecord {
                path: fx.folder.to_string_lossy().into_owned(),
                project_id: "p1".to_string(),
                branches: Vec::new(),
                provenance: None,
                identity,
            })
            .unwrap();
        assert!(!written);
    }

    #[test]
    fn leftover_error_reports_are_full_sentences_without_raw_errors() {
        for (label, outcome, leaked) in [
            (
                "Unreadable",
                LeftoverRemovalOutcome::Unreadable {
                    reason: "EACCES permission denied".into(),
                },
                "EACCES",
            ),
            (
                "GitUnknown",
                LeftoverRemovalOutcome::GitUnknown {
                    reason: "fatal: not a git repository".into(),
                },
                "fatal:",
            ),
            (
                "Unlookable",
                LeftoverRemovalOutcome::Unlookable {
                    path: PathBuf::from("/wt/proj/stuck/sub"),
                    reason: "EPERM denied".into(),
                },
                "EPERM",
            ),
            (
                "StillThere",
                LeftoverRemovalOutcome::StillThere {
                    leftovers: vec!["a.lock".into(), "b.tmp".into()],
                    more: 1,
                    error: "ENOTEMPTY directory not empty".into(),
                },
                "ENOTEMPTY",
            ),
        ] {
            let report = leftover_removal_report("/wt/proj/stuck", &outcome);
            let message = report.message.message();
            assert!(
                message.chars().next().is_some_and(char::is_uppercase) && message.ends_with('.'),
                "{label}: {message}"
            );
            assert!(
                !message.contains(leaked),
                "{label} must not embed raw error {leaked:?}: {message}"
            );
        }
    }

    /// The branches a delete of a project of `fx`'s repository counts as going
    /// because a removal under way deletes them.
    fn counted_as_going(fx: &Fixture) -> Vec<String> {
        fx.engine
            .project_delete_branches("p1")
            .leaving
            .into_iter()
            .flat_map(|leaving| leaving.branches)
            .collect()
    }

    /// Deletes the left-over folder of `fx` with its branch `feat`, which git
    /// is made to hold on to until the test lets it go: from the delete's
    /// admission until it ends, `feat` counts as going for a project delete,
    /// and not after; answers how the delete ended.
    fn delete_holding_feat_meanwhile(fx: &Fixture) -> LeftoverRemovalOutcome {
        delete_holding_feat_meanwhile_after(fx, |_| {})
    }

    /// Makes git in `fx`'s repository stop when it is about to delete `feat`,
    /// until the test lets it go on: answers the file that appears when it
    /// stops and the file that lets it go on.
    fn pause_feat_deletion(fx: &Fixture) -> (PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt as _;
        let root = fx.repo.parent().unwrap();
        let (deleting, go_on) = (root.join("deleting-feat"), root.join("go-on"));
        let hook = fx.repo.join(".git/hooks/reference-transaction");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\n\
                 grep -q ' refs/heads/feat$' || exit 0\n\
                 touch '{}'\ni=0\nwhile [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; \
                 i=$((i+1)); done\n",
                deleting.display(),
                go_on.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        (deleting, go_on)
    }

    /// [`delete_holding_feat_meanwhile`], with `started` run once the
    /// delete is admitted and has started, given the time by which it must
    /// have deleted `feat`.
    fn delete_holding_feat_meanwhile_after(
        fx: &Fixture,
        started: impl FnOnce(std::time::Instant),
    ) -> LeftoverRemovalOutcome {
        let (deleting, go_on) = pause_feat_deletion(fx);
        let LeftoverAdmission::Admitted(removal) = fx
            .engine
            .admit_leftover_removal("p1", &fx.folder, vec!["feat".to_string()])
            .expect("a known project")
        else {
            panic!("the delete is admitted");
        };
        assert_eq!(counted_as_going(fx), ["feat"], "once admitted");
        let run = std::thread::spawn(move || removal.run());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        started(deadline);
        while !deleting.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "the delete never deleted feat"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let while_deleting = counted_as_going(fx);
        std::fs::write(&go_on, "").unwrap();
        let outcome = run.join().expect("the delete ends").expect("it answers");
        assert_eq!(while_deleting, ["feat"], "while it deletes the branch");
        assert_eq!(counted_as_going(fx), Vec::<String>::new(), "once it ended");
        outcome
    }

    #[test]
    fn a_leftover_delete_counts_its_ticked_branch_as_going_until_it_ends() {
        let fx = fixture();

        let outcome = delete_holding_feat_meanwhile(&fx);

        assert!(
            matches!(outcome, LeftoverRemovalOutcome::Removed { .. }),
            "{outcome:?}"
        );
    }

    /// The folder goes while the delete, which has claimed it, waits for an
    /// operation in it: the delete finds it gone right before it would
    /// delete it, and its ticked branch counts as going until it ends.
    #[test]
    fn a_leftover_delete_whose_folder_goes_while_it_waits_counts_its_ticked_branch_as_going() {
        let fx = fixture();
        let held = fx
            .engine
            .removal_coordination
            .ops
            .hold(&fx.folder, crate::worktree_ops::WorktreeOpKind::Push)
            .unwrap();

        let outcome = delete_holding_feat_meanwhile_after(&fx, |deadline| {
            while !fx
                .engine
                .removal_coordination
                .ops
                .is_being_removed(&fx.folder)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the delete never claimed the folder"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            std::fs::remove_dir_all(&fx.folder).unwrap();
            drop(held);
        });

        assert!(
            matches!(outcome, LeftoverRemovalOutcome::FolderAlreadyGone { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_leftover_delete_whose_folder_is_gone_counts_its_ticked_branch_as_going_until_it_ends() {
        let fx = fixture();
        std::fs::remove_dir_all(&fx.folder).unwrap();

        let outcome = delete_holding_feat_meanwhile(&fx);

        assert!(
            matches!(outcome, LeftoverRemovalOutcome::FolderAlreadyGone { .. }),
            "{outcome:?}"
        );
    }
}
