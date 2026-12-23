//! The worktree manager's shared semantics: which of a project's git worktrees a
//! user may remove by hand, and what removing one does to its branch, decided in
//! one place so both surfaces answer the same.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::config::DuxPaths;
use crate::git;
use crate::model::{AgentSession, Project};
use crate::worker::{ProjectWorktreeEntry, WorkerEvent};
use crate::worktree_ops::{WorktreeOps, describe_holders};

/// What git said about a worktree's uncommitted work, or that dux could not ask:
/// a failed read is never reported as a clean worktree, since removal is forced
/// and there is no trash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DirtyState {
    /// git answered: nothing is uncommitted.
    #[default]
    Clean,
    /// git answered: there is uncommitted work to lose, `files` of them when
    /// dux counted them.
    Dirty {
        /// How many files are not committed, when dux counted them.
        files: Option<u32>,
    },
    /// git could not be asked, with its reason, so there may be work to lose.
    Unchecked(String),
    /// The worktree's folder is gone, so there is nothing on disk to lose: removing it
    /// only unregisters it from git.
    NoFolder,
}

impl DirtyState {
    /// Whether removing this worktree could lose work: git said so, or could not
    /// say and the row must not read as clean.
    pub fn has_uncommitted_work(&self) -> bool {
        match self {
            Self::Clean | Self::NoFolder => false,
            Self::Dirty { .. } | Self::Unchecked(_) => true,
        }
    }

    /// Why dux could not check, when it could not.
    pub fn unchecked_reason(&self) -> Option<&str> {
        match self {
            Self::Unchecked(reason) => Some(reason),
            Self::Clean | Self::Dirty { .. } | Self::NoFolder => None,
        }
    }
}

/// Who made a worktree the manager lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagerMaker {
    /// dux made it.
    Dux,
    /// dux cannot tell whether it or the person made it, for the reason given, so it may hold
    /// the person's work: never adopted, and removed only with its branch kept, after a
    /// confirmation that says so.
    Unknown(crate::worker::MakerDoubt),
}

/// Where a worktree the manager lists lies, and so whether it is removed from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagerPlace {
    /// In dux's worktree folder for this project.
    ProjectFolder,
    /// Elsewhere in dux's worktree folder, as under a renamed project's former
    /// name: removed from here, and no agent is started in it.
    ElsewhereInDuxFolder,
    /// dux made it for another project of the same repository, named here: that
    /// project's manager removes it.
    OtherProject {
        /// That project's name.
        name: String,
    },
    /// Outside dux's worktree folder altogether: dux does not remove it.
    OutsideDuxFolder,
    /// It is the checkout of another dux project, named here: dux does not remove it.
    OtherProjectsCheckout {
        /// That project's name.
        name: String,
    },
}

/// One row of the worktree manager: a managed worktree of a project, and
/// everything both surfaces need to render and decide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedWorktree {
    /// The canonical path git knows the worktree by.
    pub path: PathBuf,
    /// The row LABEL: the branch when there is one, else a "detached <sha>"
    /// stand-in.
    pub label: String,
    /// The real branch, `None` for a detached worktree.
    pub branch: Option<String>,
    /// Who made it.
    pub maker: ManagerMaker,
    /// What git said about the worktree's uncommitted work; both surfaces treat
    /// anything but clean as work that goes with it, since removal is forced and
    /// there is no trash.
    pub dirty: DirtyState,
    /// The agent holding this worktree, when one does; `Some` means not removable.
    pub attached_session_id: Option<String>,
    /// A removal of this worktree has already begun: listed, labelled, and not
    /// removable a second time.
    pub being_removed: bool,
    /// What other than the holding agent is using the folder: a create, something
    /// dux started still running, or a standalone agent; blocks removal.
    pub busy: Option<String>,
    /// Where it lies; anywhere but dux's worktree folder, or another project's,
    /// keeps it from being removed here.
    pub place: ManagerPlace,
}

impl ManagedWorktree {
    /// Whether the manager may remove this worktree: no holder, no busy folder,
    /// no removal begun, and it lies where this project's manager removes it.
    pub fn is_removable(&self) -> bool {
        self.attached_session_id.is_none()
            && !self.being_removed
            && self.busy.is_none()
            && self.removed_here()
    }

    /// Whether it lies where this project's manager removes it: in dux's
    /// worktree folder, and not another project's.
    pub fn removed_here(&self) -> bool {
        match self.place {
            ManagerPlace::ProjectFolder | ManagerPlace::ElsewhereInDuxFolder => true,
            ManagerPlace::OtherProject { .. }
            | ManagerPlace::OutsideDuxFolder
            | ManagerPlace::OtherProjectsCheckout { .. } => false,
        }
    }

    /// Whether an agent may be started in it as dux's own: removable, made by
    /// dux, in dux's folder for this project, and its folder there.
    pub fn is_adoptable(&self) -> bool {
        self.is_removable()
            && self.maker == ManagerMaker::Dux
            && self.place == ManagerPlace::ProjectFolder
            && self.dirty != DirtyState::NoFolder
    }

    /// What the row says besides its branch and path, when anything: why dux does
    /// not remove it here, or that its folder is gone and what removing it does.
    pub fn note(&self) -> Option<crate::prose::Prose> {
        use crate::prose::Prose;
        if let Some(note) = place_note(&self.place) {
            return Some(note);
        }
        (self.dirty == DirtyState::NoFolder).then(|| {
            Prose::new().text(
                "Its folder is not there, so removing it only unregisters it from git, deleting \
                 git's own entry for it: nothing in your folders is touched, and its branch \
                 stays.",
            )
        })
    }

    /// Why dux cannot tell who made it, or `None` when dux made it.
    pub fn maker_doubt(&self) -> Option<crate::worker::MakerDoubt> {
        match self.maker {
            ManagerMaker::Dux => None,
            ManagerMaker::Unknown(doubt) => Some(doubt),
        }
    }

    /// Whether its removal may also delete its branch: only a branch on a worktree dux knows
    /// it made whose folder is there, since one whose folder is not there is only unregistered.
    pub fn offers_branch_delete(&self) -> bool {
        self.branch.is_some()
            && self.maker == ManagerMaker::Dux
            && self.dirty != DirtyState::NoFolder
    }
}

/// Why the manager does not remove a worktree dux made that lies at `place`, or `None`
/// where it does.
fn place_note(place: &ManagerPlace) -> Option<crate::prose::Prose> {
    use crate::prose::Prose;
    match place {
        ManagerPlace::OtherProject { name } => Some(
            Prose::new()
                .text("dux made it for project ")
                .name(name.as_str())
                .text(", so remove it from that project's worktrees."),
        ),
        ManagerPlace::OutsideDuxFolder => Some(
            Prose::new()
                .text(
                    "dux made it, but it lies outside dux's worktree folder, so dux does not \
                     remove it. Remove it with ",
                )
                .name("git worktree remove")
                .text(" if you no longer want it."),
        ),
        ManagerPlace::OtherProjectsCheckout { name } => Some(
            Prose::new()
                .text("dux made it, and it is the checkout of project ")
                .name(name.as_str())
                .text(" now, so dux does not remove it."),
        ),
        ManagerPlace::ProjectFolder | ManagerPlace::ElsewhereInDuxFolder => None,
    }
}

/// Who made `entry` and where it lies, when the manager of its project lists it:
/// a worktree that is no checkout, or is another project's, and that dux has a record of
/// making, wherever it lies; one dux cannot tell who made in dux's folder for the project; and
/// one dux cannot tell who made anywhere in dux's folder whose folder is gone,
/// so its registration can be cleaned. `None` for every other worktree, the
/// person's among them.
fn manager_row(entry: &ProjectWorktreeEntry) -> Option<(ManagerMaker, ManagerPlace)> {
    use crate::worker::{MakerDoubt, WorktreeCheckout, WorktreeFolder, WorktreeMaker};
    match (&entry.checkout, entry.made_by) {
        (None, _) => {}
        (Some(WorktreeCheckout::OtherProject { name }), WorktreeMaker::Dux) => {
            return Some((
                ManagerMaker::Dux,
                ManagerPlace::OtherProjectsCheckout { name: name.clone() },
            ));
        }
        (Some(_), _) => return None,
    }
    let in_dux_folder = match entry.folder {
        WorktreeFolder::ProjectFolder => Some(ManagerPlace::ProjectFolder),
        WorktreeFolder::ElsewhereInDuxFolder => Some(ManagerPlace::ElsewhereInDuxFolder),
        WorktreeFolder::OutsideDuxFolder => None,
    };
    match entry.made_by {
        WorktreeMaker::Dux => Some((
            ManagerMaker::Dux,
            match (&entry.made_for_other, in_dux_folder) {
                (Some(name), _) => ManagerPlace::OtherProject { name: name.clone() },
                (None, Some(place)) => place,
                (None, None) => ManagerPlace::OutsideDuxFolder,
            },
        )),
        WorktreeMaker::Unknown(doubt @ (MakerDoubt::InDuxFolder | MakerDoubt::MadeHereOnce))
            if entry.folder == WorktreeFolder::ProjectFolder || entry.folder_gone =>
        {
            Some((ManagerMaker::Unknown(doubt), in_dux_folder?))
        }
        WorktreeMaker::Unknown(
            MakerDoubt::InDuxFolder
            | MakerDoubt::MadeHereOnce
            | MakerDoubt::ThroughLink
            | MakerDoubt::RecordsUnread
            | MakerDoubt::FolderUnread,
        )
        | WorktreeMaker::Person => None,
    }
}

/// Project a full worktree classification down to the manager's rows: the
/// worktrees [`manager_row`] says it lists, each with its maker and place; one
/// whose folder is gone has no uncommitted work to check.
pub(crate) fn manageable_worktrees(entries: Vec<ProjectWorktreeEntry>) -> Vec<ManagedWorktree> {
    entries
        .into_iter()
        .filter_map(|entry| {
            let (maker, place) = manager_row(&entry)?;
            Some(ManagedWorktree {
                attached_session_id: entry.existing_session_id().map(str::to_string),
                dirty: if entry.folder_gone {
                    DirtyState::NoFolder
                } else {
                    DirtyState::Clean
                },
                path: entry.path,
                label: entry.branch_name,
                branch: entry.branch,
                maker,
                being_removed: false,
                busy: None,
                place,
            })
        })
        .collect()
}

/// The worktrees of a project the manager lists but never removes, as
/// [`crate::project_browser::classify_project_worktrees`] says of them: each
/// the person made and each dux cannot tell who made that [`manager_row`]
/// leaves out, never the project's own checkout. `projects` are every dux
/// project, to name another project's checkout. Blocking: it runs git.
///
/// # Errors
///
/// Fails with git's reason when the project's worktrees cannot be listed.
pub fn list_unmanaged_worktrees(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
) -> anyhow::Result<Vec<ProjectWorktreeEntry>> {
    use crate::worker::WorktreeMaker;
    let worktrees = git::list_worktrees(Path::new(&project.path))?;
    Ok(crate::project_browser::classify_project_worktrees(
        project, paths, sessions, projects, worktrees,
    )
    .into_iter()
    .filter(|entry| manager_row(entry).is_none() && !entry.is_project_checkout())
    .filter(|entry| match entry.made_by {
        WorktreeMaker::Person | WorktreeMaker::Unknown(_) => true,
        WorktreeMaker::Dux => false,
    })
    .collect())
}

/// List a project's manageable worktrees, dirtiness included; it shells to git,
/// so run it off the UI thread and off the async reactor.
///
/// # Errors
///
/// Fails with git's reason when the project's worktrees cannot be listed.
pub fn list_manageable_worktrees(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    ops: &WorktreeOps,
) -> Result<Vec<ManagedWorktree>, String> {
    list_manageable_worktrees_with_busy(project, paths, sessions, &[], ops, &[])
}

/// Something occupying a folder, as the listing is told it: where, why, and the
/// agent it belongs to, when it is an agent's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyFolder {
    /// The occupied folder.
    pub folder: PathBuf,
    /// What is occupying it.
    pub reason: String,
    /// The agent it belongs to, when it is an agent's own.
    pub agent_id: Option<String>,
}

/// What `entry` is in use by, other than the agent that holds it; a holding agent's
/// own occupation is not counted.
pub(crate) fn in_use_by(
    entry_path: &Path,
    holder: Option<&str>,
    busy: &[BusyFolder],
) -> Option<String> {
    busy.iter()
        .filter(|occupant| holder.is_none() || occupant.agent_id.as_deref() != holder)
        .find(|occupant| crate::worktree_ops::folder_contains(entry_path, &occupant.folder))
        .map(|occupant| occupant.reason.clone())
}

/// [`list_manageable_worktrees`] with each busy folder and each folder an agent is
/// being created in marked, so no row is offered as removable when it is not; `projects` are
/// every dux project, to name another project's checkout.
///
/// # Errors
///
/// Fails with git's reason when the project's worktrees cannot be listed.
pub fn list_manageable_worktrees_with_busy(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
    ops: &WorktreeOps,
    busy: &[BusyFolder],
) -> Result<Vec<ManagedWorktree>, String> {
    list_manageable_worktrees_told(project, paths, sessions, projects, ops, busy, |e| {
        format!("{e:#}")
    })
}

/// [`list_manageable_worktrees_with_busy`] for a caller that only logs the
/// failure: it carries git's whole output, and nothing else is logged for it.
///
/// # Errors
///
/// Fails with git's whole reason when the project's worktrees cannot be listed.
pub fn list_manageable_worktrees_whole_error(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
    ops: &WorktreeOps,
    busy: &[BusyFolder],
) -> Result<Vec<ManagedWorktree>, String> {
    list_manageable_worktrees_told(project, paths, sessions, projects, ops, busy, |e| {
        crate::format_whole!("{e:#}")
    })
}

fn list_manageable_worktrees_told(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    projects: &[Project],
    ops: &WorktreeOps,
    busy: &[BusyFolder],
    tell: impl FnOnce(&anyhow::Error) -> String,
) -> Result<Vec<ManagedWorktree>, String> {
    let worktrees = git::list_worktrees(Path::new(&project.path)).map_err(|e| tell(&e))?;
    let classified = crate::project_browser::classify_project_worktrees(
        project, paths, sessions, projects, worktrees,
    );
    Ok(manageable_worktrees(classified)
        .into_iter()
        .map(|mut entry| {
            // Asked of the registry, not the sessions: an agent in its delete grace
            // period has no record, so a session snapshot would offer its folder as free.
            entry.being_removed = ops.is_being_removed(&entry.path);
            entry.busy = if ops
                .holders(&entry.path)
                .contains(&crate::worktree_ops::WorktreeOpKind::CreateAgent)
            {
                Some("an agent is being created in it".to_string())
            } else {
                in_use_by(&entry.path, entry.attached_session_id.as_deref(), busy)
            };
            if entry.dirty == DirtyState::NoFolder {
                return entry;
            }
            // A worktree dux cannot tell it made is counted, since its removal's
            // confirmation says how many files go with it.
            let checked = match entry.maker {
                ManagerMaker::Dux => git::worktree_is_dirty(&entry.path)
                    .map(|dirty| dirty.then_some(DirtyState::Dirty { files: None })),
                ManagerMaker::Unknown(_) => git::uncommitted_file_count(&entry.path)
                    .map(|files| (files > 0).then_some(DirtyState::Dirty { files: Some(files) })),
            };
            entry.dirty = match checked {
                Ok(dirty) => {
                    ops.note_good_check(&entry.path);
                    dirty.unwrap_or(DirtyState::Clean)
                }
                Err(err) => {
                    let said = crate::format_whole!("{err:#}");
                    if ops.note_failed_check(&entry.path, &said) {
                        crate::logger::warn(&format!(
                            "could not check the worktree at {} for uncommitted changes: {err:#}",
                            entry.path.display()
                        ));
                        DirtyState::Unchecked(git::unpushed_count_failure_reason(&err))
                    } else {
                        DirtyState::Unchecked(git::unpushed_count_failure_text(&err))
                    }
                }
            };
            entry
        })
        .collect())
}

/// What a removal of dux's own worktree, for an agent's delete, its project's delete or a
/// factory reset, finds at its path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeToRemove {
    /// Its live record says dux made or adopted it, and the folder there is the one recorded,
    /// or the record holds no identity to compare: the removal goes ahead.
    Duxs,
    /// Nothing is at its path, whatever the record says: git's registration of whatever
    /// worktree it has there stays, and so does every branch dux cannot show it created for
    /// the agent.
    FolderGone,
    /// A folder other than the one dux made is at its path, as a look found before or finds
    /// now: the folder and git's registration of whatever worktree is there stay, and so does
    /// every branch dux cannot show it created for the agent.
    Replaced,
    /// It stays with its branch, for the reason given as a clause to follow "the worktree was
    /// kept: ".
    Kept(crate::prose::Prose),
}

/// What a removal of dux's own worktree at `worktree` finds there, as [`WorktreeToRemove`]
/// tells, from its live record in the session database at `db` and a look at its folder.
/// Blocking: it reads the database and looks at the folder, waiting
/// [`crate::folder_wait::START_WAIT`] at most.
pub fn worktree_to_remove(db: &Path, worktree: &Path) -> WorktreeToRemove {
    use crate::leftover_folders::RecordedFolder;
    use crate::prose::Prose;
    let record = crate::storage::SessionStore::open_live(db)
        .and_then(|store| store.worktree_record_to_remove(&worktree.to_string_lossy()));
    let identity = match &record {
        Ok(crate::storage::RecordToRemove::Duxs(identity)) => *identity,
        Ok(crate::storage::RecordToRemove::NotDuxs | crate::storage::RecordToRemove::Replaced)
        | Err(_) => None,
    };
    let folder = crate::leftover_folders::recorded_folder_within(
        worktree,
        identity,
        crate::folder_wait::START_WAIT,
    );
    if folder == RecordedFolder::Missing {
        return WorktreeToRemove::FolderGone;
    }
    match record {
        Ok(crate::storage::RecordToRemove::Duxs(_)) => {}
        Ok(crate::storage::RecordToRemove::Replaced) => {
            return match folder {
                RecordedFolder::Unread => WorktreeToRemove::Kept(Prose::new().text(
                    "its folder did not answer when dux looked, so dux left it and its branch as \
                     they are",
                )),
                RecordedFolder::Same | RecordedFolder::Other | RecordedFolder::Missing => {
                    WorktreeToRemove::Replaced
                }
            };
        }
        Ok(crate::storage::RecordToRemove::NotDuxs) => {
            return WorktreeToRemove::Kept(Prose::new().text(
                "dux has no record that the worktree there now is one it made, so it left the \
                 folder and its branch as they are",
            ));
        }
        Err(err) => {
            crate::logger::warn(&format!(
                "could not read dux's record of the worktree at {}: {err:#}",
                worktree.display()
            ));
            return WorktreeToRemove::Kept(
                Prose::new()
                    .text("dux could not read its record of it, so it left the folder and its branch as they are; ")
                    .name("dux.log")
                    .text(" says why"),
            );
        }
    }
    match folder {
        RecordedFolder::Same => WorktreeToRemove::Duxs,
        RecordedFolder::Missing => WorktreeToRemove::FolderGone,
        RecordedFolder::Other => WorktreeToRemove::Replaced,
        RecordedFolder::Unread => WorktreeToRemove::Kept(Prose::new().text(
            "its folder did not answer when dux looked, so dux cannot tell it is the one it made, \
             and left it and its branch as they are",
        )),
    }
}

/// Where the sentences of a removal whose worktree folder is gone send the person to
/// unregister the worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnregisterFrom {
    /// The project's worktree manager, which is still there.
    Manager,
    /// git itself: the project is deleted, and its worktree manager with it.
    Git,
}

/// What a removal of the worktree at `worktree`, whose folder is not there, did and left, as
/// [`crate::branch_history::remove_branches_with_folder_gone`] answered: one or more whole
/// sentences, naming the worktree and the branches.
pub fn folder_gone_prose(
    worktree: &Path,
    gone: &crate::branch_history::FolderGone,
    unregister: UnregisterFrom,
) -> crate::prose::Prose {
    let path = crate::home_path::shorten_home(worktree);
    let prose = if gone.registration == crate::storage::Registration::Registered {
        let prose = crate::prose::Prose::new()
            .text("The folder of the worktree at ")
            .name(&path)
            .text(
                " is not there; it may be on a disk that is not mounted, so dux left git's \
                 registration of the worktree as it is. ",
            );
        match unregister {
            UnregisterFrom::Manager => prose.text(
                "You can unregister it from the worktree manager once you are sure the folder \
                 is not coming back.",
            ),
            UnregisterFrom::Git => prose
                .name("git worktree remove")
                .text(" unregisters it once you are sure the folder is not coming back."),
        }
    } else {
        crate::prose::Prose::new()
            .text("The worktree at ")
            .name(&path)
            .text(" was already gone.")
    };
    with_branch_outcomes(prose, gone)
}

/// What a removal of the worktree at `worktree`, where a look found a folder other than the
/// one dux made, did and left, as [`crate::branch_history::remove_branches_with_folder_gone`]
/// answered: whole sentences saying the folder stays and why, what of git's registration
/// stays and how to remove it, and what became of each branch.
pub fn replaced_prose(
    worktree: &Path,
    gone: &crate::branch_history::FolderGone,
    unregister: UnregisterFrom,
) -> crate::prose::Prose {
    let prose = crate::prose::Prose::new()
        .text("dux cannot confirm the folder at ")
        .name(crate::home_path::shorten_home(worktree))
        .text(" is the one it made, so it left the folder as it is: it may be someone else's.");
    let prose = if gone.registration == crate::storage::Registration::Registered {
        let prose = prose.text(
            " git still registers a worktree there, which dux left as it is; if it is not yours \
             either, ",
        );
        match unregister {
            UnregisterFrom::Manager => prose.text("remove it from the worktree manager."),
            UnregisterFrom::Git => prose.name("git worktree remove").text(" removes it."),
        }
    } else {
        prose.text(" git registers no worktree there.")
    };
    with_branch_outcomes(prose, gone)
}

/// `prose` followed by a sentence on what became of each branch in `gone`.
fn with_branch_outcomes(
    mut prose: crate::prose::Prose,
    gone: &crate::branch_history::FolderGone,
) -> crate::prose::Prose {
    use crate::branch_history::{BranchFate, BranchRole};
    for outcome in gone
        .branches
        .iter()
        .filter(|outcome| outcome.role == BranchRole::Current)
    {
        prose = match &outcome.fate {
            BranchFate::Deleted => prose
                .text(" dux deleted its branch ")
                .name(&outcome.name)
                .text("."),
            BranchFate::AlreadyGone => prose
                .text(" Its branch ")
                .name(&outcome.name)
                .text(" was already gone."),
            BranchFate::Moved => prose
                .text(" Its branch ")
                .name(&outcome.name)
                .text(" stays: it no longer points where it did when the delete was asked for."),
            BranchFate::Refused { reason } => prose
                .text(" Its branch ")
                .name(&outcome.name)
                .text(format!(" stays: {}.", reason.trim_end_matches('.'))),
            BranchFate::Kept(because) => prose
                .text(" Its branch ")
                .name(&outcome.name)
                .text(format!(" stays: {}.", because.reason())),
        };
    }
    let others = |deleted: bool| -> Vec<&str> {
        gone.branches
            .iter()
            .filter(|outcome| outcome.role == BranchRole::Other)
            .filter(|outcome| (outcome.fate == BranchFate::Deleted) == deleted)
            .filter(|outcome| outcome.fate != BranchFate::AlreadyGone)
            .map(|outcome| outcome.name.as_str())
            .collect()
    };
    let (deleted, kept) = (others(true), others(false));
    if !deleted.is_empty() {
        prose.push_text(" dux also deleted ");
        prose.push_names(&deleted);
        prose.push_text(".");
    }
    if !kept.is_empty() {
        prose.push_text(" dux left ");
        prose.push_names(&kept);
        prose.push_text(if kept.len() == 1 {
            " as it is: it deletes only a branch it shows it created for the agent."
        } else {
            " as they are: it deletes only a branch it shows it created for the agent."
        });
    }
    prose
}

/// The looks at dux's records of a project's worktrees under way, one per project checkout.
static RECORD_LOOKS: crate::folder_wait::Looks<PathBuf, ()> = crate::folder_wait::Looks::new();

/// Begins a look at dux's records of `project`'s worktrees in the session database at `db` on a
/// thread of its own, unless one for the project is under way, which this joins: nothing waits
/// for it, so a listing answers first. The agents whose worktree it found replaced or back are
/// told to the engine on `tx`.
pub fn look_at_records_later(
    db: &Path,
    project: &Project,
    ops: &WorktreeOps,
    tx: &Sender<WorkerEvent>,
) -> crate::folder_wait::Look<()> {
    let (db, project, ops, tx) = (db.to_path_buf(), project.clone(), ops.clone(), tx.clone());
    RECORD_LOOKS.ask(&PathBuf::from(&project.path), move || {
        let verdicts = look_at_records(&db, &project, &ops);
        if !verdicts.is_empty() {
            let _ = tx.send(WorkerEvent::WorktreeVerdicts(verdicts));
        }
    })
}

/// Reads dux's records of `project`'s worktrees in the session database at `db`, then lists
/// the worktrees of its repository and holds the records against that listing, so a record
/// written while git lists is left for the next look; a git that fails changes nothing, which
/// dux.log says. Answers the agents whose worktree it found replaced or back. Blocking: it runs
/// git.
pub(crate) fn look_at_records(
    db: &Path,
    project: &Project,
    ops: &WorktreeOps,
) -> crate::storage::HeldVerdicts {
    let held = (|| -> anyhow::Result<crate::storage::HeldVerdicts> {
        if !db.try_exists()? {
            return Ok(crate::storage::HeldVerdicts::default());
        }
        let store = crate::storage::SessionStore::open_live(db)?;
        let records = store.worktree_records_to_hold(&project.path, &project.id)?;
        #[cfg(test)]
        between_read_and_listing(&project.path);
        let listed = match git::list_worktrees(Path::new(&project.path)) {
            Ok(listed) => listed,
            Err(err) => {
                crate::logger::warn(&format!(
                    "could not list the worktrees of project {} to hold dux's records of them \
                     against what git lists, so the records stay as they are: {err:#}",
                    project.name
                ));
                return Ok(crate::storage::HeldVerdicts::default());
            }
        };
        hold_records(&store, project, records, &listed, ops)
    })();
    held.unwrap_or_else(|err| {
        crate::logger::warn(&format!(
            "could not hold dux's records of the worktrees of project {} against what git \
             lists: {err:#}",
            project.name
        ));
        crate::storage::HeldVerdicts::default()
    })
}

/// Test builds only: what tests run between a look's read of the records and its listing.
#[cfg(test)]
type BetweenHooks = std::sync::Mutex<Vec<(String, Box<dyn FnOnce() + Send>)>>;

/// Test builds only: what a test runs once a look at the records of the project whose checkout
/// is the path given has read them, before git lists its worktrees.
#[cfg(test)]
pub(crate) static BETWEEN_READ_AND_LISTING: BetweenHooks = BetweenHooks::new(Vec::new());

/// Test builds only: runs what a test set to run for the look at project checkout `checkout`
/// between its read of the records and git's listing.
#[cfg(test)]
fn between_read_and_listing(checkout: &str) {
    run_hook(&BETWEEN_READ_AND_LISTING, Path::new(checkout));
}

/// Test builds only: what a test runs once the manager's removal of the worktree at the path
/// given has marked its record being removed, before git runs.
#[cfg(test)]
pub(crate) static ONCE_REMOVAL_MARKED: BetweenHooks = BetweenHooks::new(Vec::new());

/// Test builds only: takes the first of `hooks` set for `path` and runs it.
#[cfg(test)]
fn run_hook(hooks: &BetweenHooks, path: &Path) {
    let ran = {
        let mut set = hooks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set.iter()
            .position(|(set_for, _)| Path::new(set_for) == path)
            .map(|at| set.remove(at).1)
    };
    if let Some(run) = ran {
        run();
    }
}

/// Holds `records`, dux's records of `project`'s worktrees read before git's listing `listed`,
/// against it, leaving a record whose folder a create, removal or recreate holds. Only an
/// answer of the repository the project's checkout is changes a record: a checkout that is no
/// longer a work tree's top level, or a listing without it, changes nothing; and the folder dux
/// made comes back only while git finds it a worktree of that repository. Blocking: it runs
/// git and looks at folders.
fn hold_records(
    store: &crate::storage::SessionStore,
    project: &Project,
    records: Vec<crate::storage::HeldRecord>,
    listed: &[git::GitWorktree],
    ops: &WorktreeOps,
) -> anyhow::Result<crate::storage::HeldVerdicts> {
    let Some(repository) = listed_repository(project, listed) else {
        crate::logger::warn(&format!(
            "the checkout of project {} at {} is not the top level of a repository that git \
             listed, so dux left its records of the project's worktrees as they are",
            project.name, project.path
        ));
        return Ok(crate::storage::HeldVerdicts::default());
    };
    let free = |record: &crate::storage::HeldRecord| {
        // Compared by what dux has learned, so a silent folder holds nothing up.
        let _quiet = crate::folder_wait::ask_nothing();
        ops.holders(&record.path).is_empty() && !ops.is_being_removed(&record.path)
    };
    let records = records.into_iter().filter(free).collect();
    let seen: Vec<_> = seen_by_git(store, records, listed)
        .into_iter()
        .filter(|(record, _)| free(record))
        .filter(|(record, listing)| {
            *listing != crate::storage::GitListing::Returned
                || worktree_of(Path::new(&record.path), repository)
        })
        .collect();
    store.hold_worktree_records(&seen, repository)
}

/// Whether git finds `folder` the top level of a work tree of the repository whose git common
/// directory has identity `repository`, as the folder dux made must be to come back.
/// Blocking: it runs git.
fn worktree_of(folder: &Path, repository: crate::leftover_folders::FolderIdentity) -> bool {
    git::top_level_common_dir(folder)
        .and_then(|common| {
            crate::leftover_folders::folder_identity(&common)
                .ok()
                .flatten()
        })
        .is_some_and(|common| common.is(&repository))
}

/// The identity of the git common directory of the repository whose top level `project`'s
/// checkout is, when `listed` names that checkout: `None` when git walks up from it to another
/// repository or cannot say. Blocking: it runs git.
fn listed_repository(
    project: &Project,
    listed: &[git::GitWorktree],
) -> Option<crate::leftover_folders::FolderIdentity> {
    let (top, common) = git::work_tree_identity(Path::new(&project.path))?;
    if crate::project_browser::canonical_or_original(Path::new(&project.path)) != top
        || !listed
            .iter()
            .any(|worktree| crate::project_browser::canonical_or_original(&worktree.path) == top)
    {
        return None;
    }
    crate::leftover_folders::folder_identity(&common)
        .ok()
        .flatten()
}

/// What `listed` says of each of `records`, matched by path, place, or the real folder the path
/// leads to, a listed one whose folder is not the one recorded being replaced; one whose answer
/// needs a folder that does not answer is left out. Blocking for
/// [`crate::folder_wait::START_WAIT`] at most on the folders it looks at, in all.
fn seen_by_git(
    store: &crate::storage::SessionStore,
    records: Vec<crate::storage::HeldRecord>,
    listed: &[git::GitWorktree],
) -> Vec<(crate::storage::HeldRecord, crate::storage::GitListing)> {
    use crate::folder_wait::{FolderLead, Late};
    use crate::leftover_folders::RecordedFolder;
    use crate::storage::GitListing;
    let deadline = std::time::Instant::now() + crate::folder_wait::START_WAIT;
    let listed_at: Vec<(String, Option<String>)> = listed
        .iter()
        .map(|worktree| {
            let path = worktree.path.to_string_lossy().into_owned();
            let place = store.worktree_place(&path);
            (path, place)
        })
        .collect();
    let mut seen = Vec::new();
    // A worktree git still lists is present even when git would prune it for its folder
    // being gone: a disk that is not mounted must not read as a worktree deleted.
    let (named, unnamed): (Vec<_>, Vec<_>) = records.into_iter().partition(|record| {
        listed_at.iter().any(|(path, place)| {
            *path == record.path || (record.path_in_root.is_some() && *place == record.path_in_root)
        })
    });
    let looks: Vec<_> = unnamed
        .into_iter()
        .map(|record| {
            let look = crate::folder_wait::look(Path::new(&record.path));
            (record, look)
        })
        .collect();
    let asked: Vec<_> = named
        .iter()
        .map(|record| (PathBuf::from(&record.path), record.identity))
        .collect();
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    for (record, (folder, _)) in
        named
            .into_iter()
            .zip(crate::leftover_folders::recorded_folders_within(
                &asked, left,
            ))
    {
        match (record.replaced, folder) {
            (false, RecordedFolder::Same | RecordedFolder::Missing) => {
                seen.push((record, GitListing::Listed));
            }
            (false, RecordedFolder::Other) => seen.push((record, GitListing::Replaced)),
            (true, RecordedFolder::Same) => seen.push((record, GitListing::Returned)),
            (true, RecordedFolder::Missing | RecordedFolder::Other)
            | (_, RecordedFolder::Unread) => {}
        }
    }
    let mut listed_folders = None;
    // A record found replaced comes back only where git lists the folder dux made.
    let looks = looks.into_iter().filter(|(record, _)| !record.replaced);
    for (record, look) in looks {
        let Late::Answered(place) = look.wait_until(deadline) else {
            continue;
        };
        match place.lead {
            FolderLead::NoSuchFolder => seen.push((record, GitListing::Missing)),
            FolderLead::Real(real) => {
                if let Some(folders) =
                    listed_folders.get_or_insert_with(|| real_folders_of(listed, deadline))
                {
                    let listing = if folders.contains(&real) {
                        GitListing::Listed
                    } else {
                        GitListing::Unregistered
                    };
                    seen.push((record, listing));
                }
            }
            FolderLead::Unreadable(_) => {}
        }
    }
    seen
}

/// The real folder of each worktree in `listed` whose folder is there, or `None` when one
/// does not answer by `deadline`. Blocking until then at most.
fn real_folders_of(
    listed: &[git::GitWorktree],
    deadline: std::time::Instant,
) -> Option<Vec<PathBuf>> {
    use crate::folder_wait::{FolderLead, Late};
    let looks: Vec<_> = listed
        .iter()
        .filter(|worktree| !worktree.prunable)
        .map(|worktree| crate::folder_wait::look(&worktree.path))
        .collect();
    let mut folders = Vec::new();
    for look in looks {
        match look.wait_until(deadline) {
            Late::Answered(place) => match place.lead {
                FolderLead::Real(real) => folders.push(real),
                FolderLead::NoSuchFolder => {}
                FolderLead::Unreadable(_) => return None,
            },
            Late::Waiting | Late::Never => return None,
        }
    }
    Some(folders)
}

/// What a removal request resolves to: three answers decided in one place, so the
/// web's status codes and the TUI's messages cannot disagree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemovalResolution {
    /// Not a manageable worktree of this project. dux will not remove a
    /// directory it was not asked about.
    NotManaged,
    /// An agent holds it. Deleting the agent is the supported route.
    Attached,
    /// dux made it, but it lies where this project's manager does not remove it.
    NotHere(ManagerPlace),
    /// Removable; carries the canonical path git knows it by, the branch it
    /// is on (`None` when detached, which is nothing to delete), who made it,
    /// and whether its folder is gone.
    Removable {
        /// The canonical path git knows the worktree by.
        path: PathBuf,
        /// The branch it is on, or `None` when detached.
        branch: Option<String>,
        /// Who made it.
        maker: ManagerMaker,
        /// Its folder is gone, so its removal only unregisters it.
        folder_gone: bool,
    },
}

/// Decide what a removal request resolves to; the comparison is canonical, since a
/// client may echo back a symlinked or hand-written path, and a worktree whose folder is
/// gone is named canonically through its parent.
pub fn resolve_removal(entries: Vec<ProjectWorktreeEntry>, requested: &Path) -> RemovalResolution {
    let wanted = std::fs::canonicalize(requested)
        .ok()
        .or_else(|| {
            let parent = std::fs::canonicalize(requested.parent()?).ok()?;
            Some(parent.join(requested.file_name()?))
        })
        .unwrap_or_else(|| requested.to_path_buf());
    match manageable_worktrees(entries)
        .into_iter()
        .find(|entry| entry.path == wanted)
    {
        None => RemovalResolution::NotManaged,
        Some(entry) if !entry.removed_here() => RemovalResolution::NotHere(entry.place),
        Some(entry) if !entry.is_removable() => RemovalResolution::Attached,
        Some(entry) => RemovalResolution::Removable {
            folder_gone: entry.dirty == DirtyState::NoFolder,
            path: entry.path,
            branch: entry.branch,
            maker: entry.maker,
        },
    }
}

/// Whether a worktree removal also deletes the branch it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchRemoval {
    /// Delete the branch too.
    Delete,
    /// Keep the branch.
    Keep,
}

/// What the person was asked, and answered, before a manager removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemovalAsked {
    /// The removal of a worktree dux made, with or without its branch.
    Duxs(BranchRemoval),
    /// The removal of a worktree dux cannot tell it made, after a
    /// confirmation that said so; its branch is kept.
    MakerUnknown,
}

impl RemovalAsked {
    /// What happens to the branch.
    pub(crate) fn branch(self) -> BranchRemoval {
        match self {
            Self::Duxs(branch) => branch,
            Self::MakerUnknown => BranchRemoval::Keep,
        }
    }
}

/// Which branch, if any, a removal should delete: the request AND a branch to act
/// on; a detached worktree sends nothing regardless of what was asked.
pub fn branch_to_delete(removal: BranchRemoval, branch: Option<&str>) -> Option<&str> {
    match (removal, branch) {
        (BranchRemoval::Delete, Some(branch)) => Some(branch),
        _ => None,
    }
}

/// What happened to the branch of a removed worktree, when one was targeted at
/// all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchOutcome {
    /// The branch's name.
    pub name: String,
    /// What became of it.
    pub deletion: git::BranchDeletion,
}

/// The result of a removal request: the resolution and, when removable, what
/// happened to the branch; `branch: None` means no deletion was attempted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemovalOutcome {
    /// Not a manageable worktree of this project; nothing was done.
    NotManaged,
    /// An agent holds it; nothing was done.
    Attached,
    /// A removal of this worktree has already begun (its agent was just
    /// deleted); nothing was done a second time.
    BeingRemoved,
    /// dux cannot tell whether it made this worktree, and the request was
    /// not one made after a confirmation that says so; nothing was done.
    MakerUnknown,
    /// dux made it, but it lies where this project's manager does not remove
    /// it; nothing was done.
    NotHere(ManagerPlace),
    /// Something dux started is still running in the folder; nothing was removed,
    /// and this says what it is.
    Busy {
        /// What is occupying or running in the folder.
        reason: crate::engine::KeptReason,
    },
    /// The worktree was removed.
    Removed {
        /// The path it was removed from.
        path: PathBuf,
        /// What happened to its branch, or `None` when no deletion was attempted.
        branch: Option<BranchOutcome>,
    },
}

/// Classify and remove in one hop: the entry point both surfaces call; it shells
/// to git, so run it off the UI thread and off the async reactor.
///
/// # Errors
///
/// Fails with the reason when the worktrees cannot be listed or the removal fails.
pub fn remove_managed_worktree(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    requested: &Path,
    asked: RemovalAsked,
) -> Result<RemovalOutcome, String> {
    remove_managed_worktree_once(project, paths, sessions, requested, asked, None)
        .map_err(|e| format!("{e:#}"))
}

/// What `asked` makes of a removable worktree `dux` made or not: `None` when
/// it goes ahead, else the refusal. A worktree dux cannot tell it made is
/// removed only after the confirmation that says so, and so with its branch
/// kept.
fn refused_for_its_maker(maker: ManagerMaker, asked: RemovalAsked) -> Option<RemovalOutcome> {
    match (maker, asked) {
        (ManagerMaker::Unknown(_), RemovalAsked::Duxs(_)) => Some(RemovalOutcome::MakerUnknown),
        (ManagerMaker::Dux, _) | (ManagerMaker::Unknown(_), RemovalAsked::MakerUnknown) => None,
    }
}

/// [`remove_managed_worktree`], one git attempt, its error kept typed so a caller
/// can tell a failure worth another try; on `ticket`, the branch it deletes is
/// said again as git's listing names it right before the deletion.
fn remove_managed_worktree_once(
    project: &Project,
    paths: &DuxPaths,
    sessions: &[AgentSession],
    requested: &Path,
    asked: RemovalAsked,
    ticket: Option<&crate::worktree_ops::BranchDeleteTicket>,
) -> anyhow::Result<RemovalOutcome> {
    let repo_path = PathBuf::from(&project.path);
    let worktrees = git::list_worktrees(&repo_path)?;
    let classified = crate::project_browser::classify_project_worktrees(
        project,
        paths,
        sessions,
        &[],
        worktrees,
    );
    match resolve_removal(classified, requested) {
        RemovalResolution::NotManaged => Ok(RemovalOutcome::NotManaged),
        RemovalResolution::Attached => Ok(RemovalOutcome::Attached),
        RemovalResolution::NotHere(place) => Ok(RemovalOutcome::NotHere(place)),
        RemovalResolution::Removable {
            path,
            branch,
            maker,
            folder_gone,
        } => {
            if let Some(refused) = refused_for_its_maker(maker, asked) {
                return Ok(refused);
            }
            if folder_gone {
                // Only git's registration goes, whoever made it: its folder may be on a disk
                // that is not mounted, and its branch stays.
                git::unregister_gone_worktree(&repo_path, &path)?;
                return Ok(RemovalOutcome::Removed { path, branch: None });
            }
            if let Some(branch) = branch_to_delete(asked.branch(), branch.as_deref()) {
                if let Some(ticket) = ticket {
                    ticket.names(Some(branch));
                }
                // The user asked for the branch too: `remove_worktree` deletes the
                // branch the worktree is on, and an unheld worktree has no recorded birth.
                let removed = git::remove_worktree(&repo_path, &path, branch, None)?;
                Ok(RemovalOutcome::Removed {
                    path,
                    branch: Some(BranchOutcome {
                        name: branch.to_string(),
                        deletion: removed.branch,
                    }),
                })
            } else {
                // Either the request did not ask, or the worktree is detached
                // and there is no branch to delete. Worktree only.
                git::remove_worktree_keep_branch(&repo_path, &path)?;
                Ok(RemovalOutcome::Removed { path, branch: None })
            }
        }
    }
}

/// What git's listing of `project`'s worktrees makes of `requested`.
fn classify_requested_removal(
    project: &Project,
    paths: &DuxPaths,
    requested: &Path,
) -> Result<RemovalResolution, String> {
    git::list_worktrees(Path::new(&project.path))
        .map_err(|e| format!("{e:#}"))
        .map(|worktrees| {
            resolve_removal(
                crate::project_browser::classify_project_worktrees(
                    project,
                    paths,
                    &[],
                    &[],
                    worktrees,
                ),
                requested,
            )
        })
}

/// Why an admitted managed-worktree removal did not finish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemovalError {
    /// Another filesystem is mounted at or inside the folder, or dux cannot
    /// tell whether one is, so nothing was removed.
    Mounted(crate::prose::Prose),
    /// Something is holding or running in the folder, so nothing was removed.
    InTheWay(crate::prose::Prose),
    /// Programs dux started under another agent or terminal have the folder as
    /// their current folder: the question whether to stop them and remove it,
    /// a [`crate::folder_programs::question`].
    Programs(Box<crate::status_text::StatusText>),
    /// Git unregistered the worktree, but its folder could not be removed and
    /// was left behind on disk.
    LeftoverFolder(Box<git::LeftoverWorktreeFolder>),
    /// Listing worktrees, ending processes, checking the database, or git
    /// removal itself failed.
    Failed(String),
}

impl std::fmt::Display for RemovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mounted(prose) | Self::InTheWay(prose) => f.write_str(&prose.plain()),
            Self::Programs(question) => f.write_str(question.message()),
            Self::LeftoverFolder(leftover) => std::fmt::Display::fmt(leftover, f),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RemovalError {}

/// How a person sees which worktrees the manager lists now, which a refusal
/// for a folder it no longer manages tells them to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListAgain {
    /// The web dialog, whose list is refreshed in place.
    Refresh,
    /// The terminal UI's manager, which is reopened.
    Reopen,
}

/// The refusal sentence for a worktree-manager removal that did not remove the
/// worktree, built once with every path and occupant name as a chip so both
/// surfaces render the same sentence. `None` when the worktree was removed.
pub fn outcome_refusal_prose(
    requested_path: &str,
    outcome: &RemovalOutcome,
) -> Option<crate::prose::Prose> {
    outcome_refusal_prose_listing(requested_path, outcome, ListAgain::Refresh)
}

/// [`outcome_refusal_prose`], telling the person to see the current list the
/// way `list_again` says.
pub fn outcome_refusal_prose_listing(
    requested_path: &str,
    outcome: &RemovalOutcome,
    list_again: ListAgain,
) -> Option<crate::prose::Prose> {
    match outcome {
        RemovalOutcome::NotManaged => Some(
            crate::prose::Prose::new()
                .text("Nothing was removed: ")
                .name(requested_path)
                .text(" is not a managed worktree of this project. ")
                .text(match list_again {
                    ListAgain::Refresh => "Refresh the worktree list to see what exists now.",
                    ListAgain::Reopen => "Reopen the worktree manager to see the current list.",
                }),
        ),
        RemovalOutcome::Attached => Some(
            crate::prose::Prose::new()
                .text("An agent is working in ")
                .name(requested_path)
                .text(
                    ", or one is being created on it. Delete that agent first (deleting a \
                     standalone agent leaves its folder in place).",
                ),
        ),
        RemovalOutcome::Busy { reason } => {
            let prose = crate::prose::Prose::new()
                .text("Nothing was removed from ")
                .name(crate::home_path::shorten_home(Path::new(requested_path)))
                .text(": ")
                .then(crate::engine::strip_trailing_period(reason.prose()));
            Some(match reason {
                crate::engine::KeptReason::AlreadyInstructs(_)
                | crate::engine::KeptReason::Programs(_)
                | crate::engine::KeptReason::WorktreeInside(_)
                | crate::engine::KeptReason::NotTheOneMade(_)
                | crate::engine::KeptReason::Replaced { .. }
                | crate::engine::KeptReason::FolderGone { .. } => prose.text("."),
                crate::engine::KeptReason::NeedsInstruction(_) => prose.text(
                    ". Try again once it has stopped (close that terminal, or wait for the \
                     deleted agent to finish stopping).",
                ),
            })
        }
        RemovalOutcome::BeingRemoved => Some(
            crate::prose::Prose::new()
                .text("Nothing was removed: ")
                .name(requested_path)
                .text(
                    " is already being removed because the agent that owned it was just deleted. \
                     Wait for that removal to finish.",
                ),
        ),
        RemovalOutcome::MakerUnknown => Some(
            crate::prose::Prose::new()
                .text("Nothing was removed: dux cannot tell whether you or dux made ")
                .name(requested_path)
                .text(", so it may hold your work. ")
                .text(match list_again {
                    ListAgain::Refresh => "Refresh the worktree list, ",
                    ListAgain::Reopen => "Reopen the worktree manager, ",
                })
                .text("which says so, and remove it there if you no longer want it."),
        ),
        RemovalOutcome::NotHere(place) => place_note(place).map(|note| {
            crate::prose::Prose::new()
                .text("Nothing was removed: ")
                .name(requested_path)
                .text(" ")
                .then(note)
        }),
        RemovalOutcome::Removed { .. } => None,
    }
}

/// What the confirmation before removing a worktree dux cannot tell it made
/// says, one sentence per fact: dux cannot tell whether the person or dux made
/// the worktree at `path`, what is uncommitted in it by `dirty`, that removing
/// it deletes that, and that its `branch` is kept, since dux deletes only
/// branches it knows it created.
pub fn unknown_maker_removal_prose(
    path: &str,
    branch: Option<&str>,
    dirty: &DirtyState,
) -> crate::prose::Prose {
    if *dirty == DirtyState::NoFolder {
        return gone_folder_removal_prose(path, branch);
    }
    let prose = crate::prose::Prose::new()
        .text("dux cannot tell whether you or dux made the worktree at ")
        .name(path)
        .text(", so it may hold your work. ");
    let prose = match dirty {
        DirtyState::Clean => prose.text("It has no uncommitted files. "),
        DirtyState::Dirty { files: Some(1) } => {
            prose.text("It has 1 uncommitted file, and removing the worktree deletes it. ")
        }
        DirtyState::Dirty { files: Some(files) } => prose.text(format!(
            "It has {files} uncommitted files, and removing the worktree deletes them. "
        )),
        DirtyState::Dirty { files: None } => {
            prose.text("It has uncommitted files, and removing the worktree deletes them. ")
        }
        DirtyState::Unchecked(reason) => prose.text(format!(
            "dux could not count its uncommitted files ({}), so removing the worktree may \
             delete work. ",
            reason.trim_end_matches('.')
        )),
        DirtyState::NoFolder => return gone_folder_removal_prose(path, branch),
    };
    match branch {
        Some(branch) => prose
            .text("Its branch ")
            .name(branch)
            .text(" is kept: dux deletes only branches it knows it created."),
        None => prose.text("It has no branch checked out, so no branch goes with it."),
    }
}

/// What the confirmation before removing the worktree at `path` whose folder is not there
/// says, whoever made it: the folder may only be on a disk that is not mounted, the removal
/// unregisters it from git, deleting git's own entry for it and nothing in the person's folders,
/// and its `branch` stays.
pub fn gone_folder_removal_prose(path: &str, branch: Option<&str>) -> crate::prose::Prose {
    let prose = crate::prose::Prose::new()
        .text("The folder of the worktree at ")
        .name(path)
        .text(
            " is not there; it may be on a disk that is not mounted. Removing the worktree only \
             unregisters it from git, deleting git's own entry for it; nothing in your folders \
             is touched. ",
        );
    match branch {
        Some(branch) => prose.text("Its branch ").name(branch).text(" stays."),
        None => prose.text("It has no branch checked out."),
    }
}

/// The sentence for a worktree kept because something held or occupied it,
/// starting with a capital and carrying the folder as a chip. Whether a second
/// instruction is appended comes from the typed `reason`, never from its words.
fn in_the_way_prose(worktree: &Path, reason: &crate::engine::KeptReason) -> crate::prose::Prose {
    let prose = crate::prose::Prose::new()
        .text("The worktree at ")
        .name(crate::home_path::shorten_home(worktree))
        .text(" was kept: ")
        .then(crate::engine::strip_trailing_period(reason.prose()));
    match reason {
        crate::engine::KeptReason::AlreadyInstructs(_)
        | crate::engine::KeptReason::Programs(_)
        | crate::engine::KeptReason::WorktreeInside(_)
        | crate::engine::KeptReason::NotTheOneMade(_)
        | crate::engine::KeptReason::Replaced { .. }
        | crate::engine::KeptReason::FolderGone { .. } => prose.text("."),
        crate::engine::KeptReason::NeedsInstruction(_) => {
            prose.text(". Remove it from the worktree manager once that has finished.")
        }
    }
}

/// Wait at most `wait` for the operations holding `worktree`; the sentence
/// naming those still there.
fn holders_still_there(
    lease: &crate::worktree_ops::RemovalLease,
    worktree: &Path,
    wait: std::time::Duration,
) -> Option<crate::prose::Prose> {
    let still = lease.wait_for_holders(wait).err()?;
    Some(wait_expired_prose(
        worktree,
        wait,
        &describe_holders(&still),
    ))
}

/// The sentence when operations in `worktree` outlasted `waited`, carrying the
/// folder and config names as chips.
fn wait_expired_prose(
    worktree: &Path,
    waited: std::time::Duration,
    still: &str,
) -> crate::prose::Prose {
    crate::prose::Prose::new()
        .text("The worktree at ")
        .name(crate::home_path::shorten_home(worktree))
        .text(format!(
            " was kept: dux waited {} seconds for {still} to finish and it had not. Remove it \
             from the worktree manager once that is done, or raise ",
            waited.as_secs()
        ))
        .name("removal_wait_seconds")
        .text(" in ")
        .name("config.toml")
        .text(".")
}

/// The sentence when standalone-agent processes still run in or under
/// `worktree`, carrying both the worktree and the folders they started in as chips.
fn standalone_processes_in_the_way_prose(
    registry: &crate::process_sessions::AgentProcessRegistry,
    worktree: &Path,
) -> Option<crate::prose::Prose> {
    let sessions = registry.standalone_sessions_in(worktree);
    if sessions.is_empty() {
        return None;
    }
    let running = match registry.running_members(&sessions, &[]) {
        Ok(running) => running,
        Err(reason) => {
            return Some(in_the_way_prose(
                worktree,
                &crate::engine::KeptReason::AlreadyInstructs(crate::prose::Prose::from(
                    reason.as_str(),
                )),
            ));
        }
    };
    if running.is_empty() {
        return None;
    }
    let short_worktree = crate::home_path::shorten_home(worktree);
    let started_in: Vec<String> = registry
        .folders_of(&sessions)
        .into_iter()
        .map(|folder| crate::home_path::shorten_home(&folder))
        .collect();
    let (some, are, them) = if running.len() == 1 {
        ("a process", "is", "it")
    } else {
        ("processes", "are", "them")
    };
    let described = crate::process_sessions::describe(&running);
    let mut prose = crate::prose::Prose::new()
        .text("The worktree at ")
        .name(&short_worktree)
        .text(format!(
            " was kept: {some} that a standalone agent started in "
        ));
    crate::engine::push_started_in_folders(&mut prose, &short_worktree, &started_in);
    prose.push_text(format!(
        " {are} still running ({described}). dux never ends a standalone agent's processes; stop \
         {them}, then remove the worktree from the worktree manager."
    ));
    Some(prose)
}

/// The sentence for a worktree git unregistered whose folder stayed on disk,
/// with the folder, leftovers, branches and commands as chips.
pub fn leftover_folder_prose(leftover: &git::LeftoverWorktreeFolder) -> crate::prose::Prose {
    leftover.prose()
}

/// The answer a removal gives at once for a classification it cannot act on, or
/// `None` when the worktree is removable.
fn removal_refusal(
    classified: Result<RemovalResolution, String>,
    asked: RemovalAsked,
) -> Option<Result<RemovalOutcome, RemovalError>> {
    match classified {
        Ok(RemovalResolution::Removable { maker, .. }) => {
            refused_for_its_maker(maker, asked).map(Ok)
        }
        Ok(RemovalResolution::NotManaged) => Some(Ok(RemovalOutcome::NotManaged)),
        Ok(RemovalResolution::Attached) => Some(Ok(RemovalOutcome::Attached)),
        Ok(RemovalResolution::NotHere(place)) => Some(Ok(RemovalOutcome::NotHere(place))),
        Err(message) => Some(Err(RemovalError::Failed(message))),
    }
}

/// Say on `ticket` which branch the removal deletes, by git's listing,
/// `classified`, and the person's answer, `asked`.
fn note_branch_going(
    ticket: Option<&crate::worktree_ops::BranchDeleteTicket>,
    classified: &Result<RemovalResolution, String>,
    asked: RemovalAsked,
) {
    if let Some(ticket) = ticket
        && let Ok(RemovalResolution::Removable { branch, .. }) = classified
    {
        ticket.names(branch_to_delete(asked.branch(), branch.as_deref()));
    }
}

/// End what dux started in the folder and left behind, refusing while a
/// standalone agent's processes run there, since those are never ended.
fn end_processes_left_in(
    registry: &crate::process_sessions::AgentProcessRegistry,
    processes: &crate::engine::RemovalProcesses,
    worktree: &Path,
    requested: &str,
    kept: &dyn Fn(crate::engine::KeptReason) -> RemovalError,
) -> Result<(), RemovalError> {
    // A standalone agent's processes are never ended; while any run here
    // the folder is kept, before anything else is ended.
    if let Some(prose) = standalone_processes_in_the_way_prose(registry, worktree) {
        return Err(RemovalError::InTheWay(prose));
    }
    if let Some(reason) = crate::engine::cwd_keeps_reason(
        registry,
        requested,
        processes,
        crate::engine::RemovalPlace::CreatedFolder,
    ) {
        return Err(kept(reason));
    }
    // The folder is deleted whole by git, so a mount at or inside it is found
    // before anything there is ended.
    crate::engine::end_agent_processes_before_removal(processes, registry, requested).map_err(
        |err| match err.downcast::<git::WorktreeMounted>() {
            Ok(mounted) => RemovalError::Mounted(mounted.prose()),
            Err(err) => RemovalError::Failed(format!("{err:#}")),
        },
    )
}

/// A removal the engine admitted: decided against live sessions and the registry.
/// Nothing is announced yet: the worker announces the removal once git's
/// listing confirms the folder is one of the project's worktrees, and nothing
/// new starts in it from then on.
#[derive(Debug)]
pub struct AdmittedRemoval {
    /// The registry the removal claims the folder in, once git's listing confirms
    /// it is one of the project's worktrees: nothing is claimed before that.
    pub(crate) ops: WorktreeOps,
    /// When the person asked for the branch too, its record in `ops` from the
    /// admission until the removal ends: unnamed until git's listing names
    /// the branch.
    pub(crate) branch: Option<crate::worktree_ops::BranchDeleteTicket>,
    pub(crate) project: Project,
    pub(crate) paths: DuxPaths,
    pub(crate) requested: PathBuf,
    pub(crate) asked: RemovalAsked,
    pub(crate) wait: std::time::Duration,
    /// Every process session dux registered as started in the folder, ended
    /// before git runs, and the registry for the last look after the wait.
    pub(crate) processes: crate::engine::RemovalProcesses,
    pub(crate) registry: crate::process_sessions::AgentProcessRegistry,
    /// Where the removal says how it ended when a folder stopped answering
    /// meanwhile and answered again later.
    pub(crate) told: std::sync::mpsc::Sender<crate::worker::WorkerEvent>,
    /// The key of the final that said so, which what `told` hears replaces.
    pub(crate) late_key: Option<String>,
}

impl AdmittedRemoval {
    /// Say under `key`, the key of the final this removal ends on, how it
    /// ended when it outlived a folder that stopped answering.
    #[must_use]
    pub fn ending_under(mut self, key: &str) -> Self {
        self.late_key = Some(key.to_string());
        self
    }

    /// What the removal will wait for before it runs, if anything: the busy
    /// sentence names it.
    pub fn waiting_for(&self) -> Option<String> {
        let holders = self.ops.holders(&self.requested);
        (!holders.is_empty()).then(|| describe_holders(&holders))
    }

    /// Wait (bounded) for the operations still running in the worktree, then
    /// classify and remove it. Shells to git and blocks: worker threads only.
    ///
    /// # Errors
    ///
    /// Fails with a typed [`RemovalError`] when operations in the worktree do
    /// not finish in time, processes cannot be ended, git leaves the folder
    /// behind, or the removal itself fails.
    pub fn run(self) -> Result<RemovalOutcome, RemovalError> {
        let worktree = self.requested.clone();
        let project = PathBuf::from(&self.project.path);
        let silent = |silent: &Path| {
            RemovalError::InTheWay(crate::folder_wait::kept_because_silent(&worktree, silent))
        };
        let folders = [worktree.clone(), project];
        if let Some(folder) =
            crate::folder_wait::unanswered_among(folders.iter().map(PathBuf::as_path)).first()
        {
            return Err(silent(folder));
        }
        let (told, late_worktree) = (self.told.clone(), worktree.clone());
        let late_key = self.late_key.clone();
        crate::folder_wait::unless_silent(
            &folders,
            move || self.run_while_it_answers(),
            move |ended| {
                let status = match ended {
                    Ok(outcome) => late_removal_status(&late_worktree, outcome),
                    Err(crate::folder_wait::Panicked) => crate::engine::StatusUpdate::warning(
                        crate::folder_wait::panicked_after_giving_up(
                            crate::folder_wait::Doing::Deleting,
                            &late_worktree,
                        ),
                    ),
                };
                crate::folder_wait::say_how_it_ended(&told, late_key, status);
            },
        )
        .unwrap_or_else(|folder| {
            Err(RemovalError::InTheWay(crate::folder_wait::gave_up(
                crate::folder_wait::Doing::Deleting,
                &worktree,
                &folder,
            )))
        })
    }

    /// [`Self::run`], for as long as the folders answer.
    pub(crate) fn run_while_it_answers(self) -> Result<RemovalOutcome, RemovalError> {
        let Self {
            ops,
            project,
            paths,
            requested,
            asked,
            wait,
            processes,
            registry,
            ..
        } = self;
        // Classified FIRST against git's listing: a path that is not a managed
        // worktree is refused before anything is waited for or ended.
        let classified = classify_requested_removal(&project, &paths, &requested);
        // Refused before anything is claimed, so a non-worktree path never reads as
        // being removed; the worktree git reports is canonical, never the request's spelling.
        let worktree = match &classified {
            Ok(RemovalResolution::Removable { path, .. }) => path.clone(),
            _ => requested.clone(),
        };
        if let Some(refused) = removal_refusal(classified, asked) {
            return refused;
        }
        let lease = match ops.announce_removal(&worktree) {
            crate::worktree_ops::RemovalClaim::Lead(lease) => lease,
            crate::worktree_ops::RemovalClaim::Join(_) => return Ok(RemovalOutcome::BeingRemoved),
        };
        // Re-validated under the claim: one occupancy rule (containment, never path
        // equality) over the agents and projects the session database has now.
        let reclassified = classify_requested_removal(&project, &paths, &requested);
        let branch = self.branch.as_ref();
        note_branch_going(branch, &reclassified, asked);
        let refused = removal_refusal(reclassified, asked).or_else(|| {
            match crate::engine::stored_occupant(&paths.sessions_db_path, &ops, &worktree, None) {
                Ok(None) => None,
                Ok(Some(occupant)) => Some(Ok(occupant.manager_outcome(&worktree))),
                Err(message) => Some(Err(RemovalError::Failed(message))),
            }
        });
        if let Some(refused) = refused {
            // Dropping the lease unfinished withdraws the claim.
            drop(lease);
            return refused;
        }
        if let Some(prose) = holders_still_there(&lease, &worktree, wait) {
            lease.finish(Err(crate::status_text::StatusText::from(prose.clone())));
            return Err(RemovalError::InTheWay(prose));
        }
        // Programs standing in the worktree are a question: stop them and remove
        // it, or keep it. Anything else in the way is said as it is.
        // Said of the folder as the request spelled it, the spelling the person
        // was shown, never the one git resolved.
        let kept = |reason| kept_error(&project.id, &requested, asked, reason);
        // What dux started in the folder and left behind is ended first, then the
        // folder is looked at once more under the claim.
        let requested_text = worktree.to_string_lossy().into_owned();
        // A worktree inside keeps this one before anything in it is ended; the
        // last look asks again, for one made while the removal waited.
        if let Some(reason) = inside_before_ending(&ops, &project.path, &requested) {
            let error = kept(reason);
            lease.finish(Err(removal_error_status(&error)));
            return Err(error);
        }
        let processes = chosen_again(&registry, &worktree, processes);
        if let Err(error) =
            end_processes_left_in(&registry, &processes, &worktree, &requested_text, &kept)
        {
            lease.finish(Err(removal_error_status(&error)));
            return Err(error);
        }
        let look = || {
            crate::engine::wait_then_last_look_in(
                &lease,
                &requested_text,
                wait,
                |_| {},
                &[&registry],
                crate::engine::RemovalPlace::CreatedFolder,
                || {
                    last_look(
                        &lease,
                        &registry,
                        &processes,
                        &paths,
                        &project.path,
                        &requested,
                    )
                },
            )
            .map_err(kept)
        };
        let outcome = crate::engine::remove_after_last_look_with(
            look,
            || recorded_removal(&project, &paths, &worktree, asked, branch),
            |err| match err.downcast::<git::LeftoverWorktreeFolder>() {
                Ok(leftover) => RemovalError::LeftoverFolder(Box::new(leftover)),
                Err(err) => match err.downcast::<git::WorktreeMounted>() {
                    Ok(mounted) => RemovalError::Mounted(mounted.prose()),
                    Err(err) => RemovalError::Failed(format!("{err:#}")),
                },
            },
        );
        lease.finish(lease_outcome(&outcome));
        outcome
    }
}

/// The manager's one removal of the worktree at `worktree` by git, a folder it leaves
/// behind recorded for the manager, with its record saying it is being removed first
/// and settled by a look at its folder after, which nothing waits for. Blocking.
fn recorded_removal(
    project: &Project,
    paths: &DuxPaths,
    worktree: &Path,
    asked: RemovalAsked,
    branch: Option<&crate::worktree_ops::BranchDeleteTicket>,
) -> anyhow::Result<RemovalOutcome> {
    let mark = record_removal_begun(paths, project, worktree);
    #[cfg(test)]
    run_hook(&ONCE_REMOVAL_MARKED, worktree);
    let removed = remove_managed_worktree_once(project, paths, &[], worktree, asked, branch)
        .map_err(|err| {
            crate::leftover_folders::record_if_leftover(
                &paths.sessions_db_path,
                Path::new(&project.path),
                &project.id,
                None,
                err,
            )
        });
    record_removal_ended(paths, worktree, mark);
    removed
}

/// Records that the manager is removing the worktree at `worktree`, with a record of
/// unknown origin when dux has none, answering the mark its settle names; a failure is
/// logged and the removal goes on.
fn record_removal_begun(
    paths: &DuxPaths,
    project: &Project,
    worktree: &Path,
) -> Option<crate::storage::RemovalMark> {
    let path = worktree.to_string_lossy();
    let recorded =
        crate::storage::SessionStore::open_live(&paths.sessions_db_path).and_then(|store| {
            store.worktree_removing(
                &crate::storage::NewWorktreeRecord {
                    project: crate::storage::RecordProject {
                        id: &project.id,
                        name: Some(&project.name),
                        path: Some(&project.path),
                    },
                    path: &path,
                    path_in_root: None,
                    branch: None,
                    branch_origin: None,
                },
                crate::storage::WorktreeStateReason::WorktreeManager,
            )
        });
    recorded
        .inspect_err(|err| {
            crate::logger::warn(&format!(
                "could not record that the worktree at {path} is being removed: {err:#}"
            ));
        })
        .ok()
}

/// Settles the record `mark` names of the worktree the manager removed at `worktree` by a
/// look at its folder, on a thread of its own.
fn record_removal_ended(
    paths: &DuxPaths,
    worktree: &Path,
    mark: Option<crate::storage::RemovalMark>,
) {
    crate::agent_job::settle_removal_record_later(
        paths.sessions_db_path.clone(),
        worktree.to_path_buf(),
        mark,
    );
}

/// What keeps the worktree `lease` removes, which the request spelled
/// `requested`, after the wait: an occupant, or a worktree git lists for the
/// repository at `repo` inside it. Blocking.
fn last_look(
    lease: &crate::worktree_ops::RemovalLease,
    registry: &crate::process_sessions::AgentProcessRegistry,
    processes: &crate::engine::RemovalProcesses,
    paths: &DuxPaths,
    repo: &str,
    requested: &Path,
) -> Option<crate::engine::KeptReason> {
    crate::engine::occupant_after_wait(
        lease,
        registry,
        registry,
        processes,
        Some((&paths.sessions_db_path, None)),
    )
    .or_else(|| worktree_inside_keeps(repo, requested))
}

/// Why the manager keeps the worktree the request spelled `requested`, of the
/// repository at `repo`: a worktree inside it. Blocking.
fn worktree_inside_keeps(repo: &str, requested: &Path) -> Option<crate::engine::KeptReason> {
    crate::engine::removal::worktree_inside_keeps(
        repo,
        &requested.to_string_lossy(),
        None,
        REMOVE_AGAIN,
    )
}

/// Why the manager keeps the worktree the request spelled `requested`, of the
/// repository at `repo`, before anything in it is ended: a worktree inside it
/// that is not being removed itself. Blocking.
fn inside_before_ending(
    ops: &WorktreeOps,
    repo: &str,
    requested: &Path,
) -> Option<crate::engine::KeptReason> {
    crate::engine::removal::worktree_inside_keeps_before_ending(
        repo,
        &requested.to_string_lossy(),
        None,
        REMOVE_AGAIN,
        &|inner| ops.removal_announced_at(inner),
    )
}

/// What the person does once a worktree inside one the manager kept is out.
const REMOVE_AGAIN: &str = "remove this one again";

/// The error for a worktree kept by `reason`: programs standing in it are the
/// question whether to stop them and remove it; anything else is said as it is.
fn kept_error(
    project_id: &str,
    worktree: &Path,
    asked: RemovalAsked,
    reason: crate::engine::KeptReason,
) -> RemovalError {
    match reason {
        crate::engine::KeptReason::Programs(programs) => RemovalError::Programs(Box::new(
            crate::folder_programs::question(crate::folder_programs::StopProgramsTarget {
                asked: crate::folder_programs::QuestionId::next(),
                project_id: project_id.to_string(),
                folder: worktree.to_string_lossy().into_owned(),
                delete_branch: asked.branch() == BranchRemoval::Delete,
                maker_unknown: asked == RemovalAsked::MakerUnknown,
                programs: programs.programs.iter().map(Into::into).collect(),
            }),
        )),
        other => RemovalError::InTheWay(in_the_way_prose(worktree, &other)),
    }
}

fn removal_error_status(error: &RemovalError) -> crate::status_text::StatusText {
    match error {
        RemovalError::Mounted(prose) | RemovalError::InTheWay(prose) => {
            crate::status_text::StatusText::from(prose.clone())
        }
        RemovalError::Programs(question) => (**question).clone(),
        _ => crate::status_text::StatusText::plain(error.to_string()),
    }
}

/// What a manager removal tells the removals that joined it.
fn lease_outcome(
    outcome: &Result<RemovalOutcome, RemovalError>,
) -> crate::worktree_ops::RemovalResult {
    match outcome {
        Ok(RemovalOutcome::Removed {
            branch: Some(branch),
            ..
        }) => Ok(crate::engine::RemovedBranches::Deleted(git::RemoveResult {
            branch: branch.deletion.clone(),
            initial_branch: None,
        })),
        Ok(_) => Ok(crate::engine::RemovedBranches::Kept(
            crate::model::BranchKeptReason::UserDeclined,
        )),
        Err(RemovalError::Mounted(prose) | RemovalError::InTheWay(prose)) => {
            Err(crate::status_text::StatusText::from(prose.clone()))
        }
        Err(RemovalError::Programs(question)) => Err((**question).clone()),
        Err(error) => Err(crate::status_text::StatusText::plain(error.to_string())),
    }
}

/// What the engine answered a manager removal request with.
#[derive(Debug)]
pub enum RemovalAdmission {
    /// Refused at once, against live state: an agent holds it, one is being
    /// created on it, or its removal has already begun.
    Refused(RemovalOutcome),
    /// Admitted: the removal goes ahead.
    Admitted(Box<AdmittedRemoval>),
}

/// What a surface says after a successful removal, derived from what happened and
/// never from the request's checkbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovalReport {
    /// The sentence reporting the removal.
    pub message: crate::status_text::StatusText,
    /// A branch git refused to delete is a warning, not a success: the worktree
    /// went and the branch did not.
    pub warning: bool,
}

/// `processes` with the programs to end chosen again in `worktree`, from what
/// fresh looks at their start folders learned. Blocking.
fn chosen_again(
    registry: &crate::process_sessions::AgentProcessRegistry,
    worktree: &Path,
    processes: crate::engine::RemovalProcesses,
) -> crate::engine::RemovalProcesses {
    let _ = crate::engine::look_again_at_folders(&[registry], &[]);
    crate::engine::RemovalProcesses {
        sessions: registry.sessions_in(worktree),
        ..processes
    }
}

/// What a removal that went on after its folder stopped answering says once it
/// ended.
fn late_removal_status(
    worktree: &Path,
    outcome: Result<RemovalOutcome, RemovalError>,
) -> crate::engine::StatusUpdate {
    let shown = crate::home_path::shorten_home(worktree);
    let why = match outcome {
        Ok(RemovalOutcome::Removed { path, branch }) => {
            let report = removal_report(&crate::home_path::shorten_home(&path), branch.as_ref());
            return if report.warning {
                crate::engine::StatusUpdate::warning(report.message)
            } else {
                crate::engine::StatusUpdate::info(report.message)
            };
        }
        Ok(RemovalOutcome::Busy { reason }) => reason.into_prose(),
        Ok(
            RemovalOutcome::NotManaged
            | RemovalOutcome::Attached
            | RemovalOutcome::BeingRemoved
            | RemovalOutcome::MakerUnknown
            | RemovalOutcome::NotHere(_),
        ) => crate::prose::Prose::from("It is no longer a worktree dux may remove."),
        Err(RemovalError::Mounted(prose) | RemovalError::InTheWay(prose)) => prose,
        Err(other) => crate::prose::Prose::from(other.to_string().as_str()),
    };
    crate::engine::StatusUpdate::warning(
        crate::prose::Prose::new()
            .text("The worktree at ")
            .name(shown)
            .text(" answers again, and dux did not finish removing it. ")
            .then(why.into_sentence())
            .text(" Open the worktree manager to see what is left."),
    )
}

/// The report for a successful removal; its branch half is honest about why a
/// branch survived.
pub fn removal_report(worktree_path: &str, branch: Option<&BranchOutcome>) -> RemovalReport {
    let Some(branch) = branch else {
        return RemovalReport {
            message: crate::status_text![
                "Removed the worktree at ",
                n(worktree_path),
                ". Its branch, if it had one, was kept: \
                 you did not ask for it."
            ],
            warning: false,
        };
    };
    match &branch.deletion {
        git::BranchDeletion::Deleted => RemovalReport {
            message: crate::status_text![
                "Removed the worktree at ",
                n(worktree_path),
                " and deleted its branch ",
                q(branch.name),
                "."
            ],
            warning: false,
        },
        git::BranchDeletion::AlreadyGone => RemovalReport {
            message: crate::status_text![
                "Removed the worktree at ",
                n(worktree_path),
                ". Its branch ",
                q(branch.name),
                " was already gone."
            ],
            warning: false,
        },
        git::BranchDeletion::Refused { reason } => RemovalReport {
            message: crate::status_text![
                "Removed the worktree at ",
                n(worktree_path),
                ", but its branch is still there. ",
                git::branch_refusal_note(&branch.name, reason)
            ],
            warning: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProjectBranchStatus, ProviderKind, SessionStatus};
    use chrono::Utc;
    use std::fs;

    fn project(root: &Path, repo: &Path) -> (Project, DuxPaths) {
        let project = Project {
            id: "project-1".to_string(),
            name: "demo".to_string(),
            path: repo.to_string_lossy().to_string(),
            explicit_default_provider: None,
            default_provider: ProviderKind::new("codex"),
            leading_branch: Some("main".to_string()),
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::default(),
            current_branch: "main".to_string(),
            branch_status: ProjectBranchStatus::Leading,
            path_missing: false,
            created_at: None,
        };
        let paths = DuxPaths {
            root: root.to_path_buf(),
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("lock"),
            socket_path: root.join("dux.sock"),
        };
        (project, paths)
    }

    fn session(worktree: &Path) -> AgentSession {
        AgentSession {
            id: "session-1".to_string(),
            slot_tab_id: "session-1-slot".to_string(),
            provider: ProviderKind::new("codex"),
            title: None,
            started_providers: Vec::new(),
            desired_running: false,
            auto_reopen_enabled: true,
            status: SessionStatus::Detached,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_focused_tab: None,
            workspace: crate::model::AgentWorkspace::Managed(crate::model::ManagedWorkspace {
                project_id: "project-1".to_string(),
                project_path: None,
                source_branch: "main".to_string(),
                branch_name: "held".to_string(),
                initial_branch: "held".to_string(),
                branch_provenance: crate::model::BranchProvenance::CreatedByDux,
                worktree_path: worktree.to_string_lossy().to_string(),
            }),
        }
    }

    /// A classification with four worktrees: the project checkout, a free
    /// managed one, a managed one an agent holds, and an external one.
    fn classified(root: &Path) -> (PathBuf, PathBuf, PathBuf, Vec<ProjectWorktreeEntry>) {
        let repo = root.join("repo");
        let free = root.join("worktrees").join("demo").join("free");
        let held = root.join("worktrees").join("demo").join("held");
        let external = root.join("external");
        for dir in [&repo, &free, &held, &external] {
            fs::create_dir_all(dir).unwrap();
        }
        let (project, paths) = project(root, &repo);
        crate::test_git::record_dux_worktree(
            &paths.sessions_db_path,
            &project.id,
            &free,
            Some("free"),
        );
        let sessions = vec![session(&held)];
        let worktrees = vec![
            git::GitWorktree {
                path: repo.clone(),
                head: Some("0000000".to_string()),
                branch_name: Some("main".to_string()),
                ..git::GitWorktree::default()
            },
            git::GitWorktree {
                path: free.clone(),
                head: Some("1111111".to_string()),
                branch_name: Some("free".to_string()),
                ..git::GitWorktree::default()
            },
            git::GitWorktree {
                path: held.clone(),
                head: Some("2222222".to_string()),
                branch_name: Some("held".to_string()),
                ..git::GitWorktree::default()
            },
            git::GitWorktree {
                path: external.clone(),
                head: Some("3333333".to_string()),
                branch_name: Some("feature".to_string()),
                ..git::GitWorktree::default()
            },
        ];
        let entries = crate::project_browser::classify_project_worktrees(
            &project,
            &paths,
            &sessions,
            &[],
            worktrees,
        );
        (
            free.canonicalize().unwrap(),
            held.canonicalize().unwrap(),
            external.canonicalize().unwrap(),
            entries,
        )
    }

    #[test]
    fn the_manager_lists_managed_worktrees_only() {
        let root = tempfile::tempdir().unwrap();
        let (free, held, _external, entries) = classified(root.path());
        let rows = manageable_worktrees(entries);
        let paths = rows.iter().map(|row| row.path.clone()).collect::<Vec<_>>();
        assert!(paths.contains(&free), "the free managed worktree is listed");
        assert!(
            paths.contains(&held),
            "an attached worktree is still listed, marked rather than hidden"
        );
        assert_eq!(
            paths.len(),
            2,
            "the project checkout and the external worktree are not the manager's"
        );
    }

    #[test]
    fn an_attached_worktree_is_listed_but_not_removable() {
        let root = tempfile::tempdir().unwrap();
        let (free, held, _external, entries) = classified(root.path());
        let rows = manageable_worktrees(entries);
        let free_row = rows.iter().find(|row| row.path == free).unwrap();
        let held_row = rows.iter().find(|row| row.path == held).unwrap();
        assert!(free_row.is_removable());
        assert_eq!(free_row.branch.as_deref(), Some("free"));
        assert!(!held_row.is_removable());
        assert_eq!(held_row.attached_session_id.as_deref(), Some("session-1"));
    }

    #[test]
    fn resolving_a_removal_answers_the_three_cases() {
        let root = tempfile::tempdir().unwrap();
        let (free, held, external, entries) = classified(root.path());
        assert_eq!(
            resolve_removal(entries.clone(), &free),
            RemovalResolution::Removable {
                folder_gone: false,
                path: free.clone(),
                branch: Some("free".to_string()),
                maker: ManagerMaker::Dux,
            }
        );
        assert_eq!(
            resolve_removal(entries.clone(), &held),
            RemovalResolution::Attached
        );
        assert_eq!(
            resolve_removal(entries.clone(), &external),
            RemovalResolution::NotManaged,
            "an external worktree is not the manager's to remove"
        );
        assert_eq!(
            resolve_removal(entries, &root.path().join("nowhere")),
            RemovalResolution::NotManaged
        );
    }

    #[test]
    fn a_detached_worktree_resolves_with_no_branch() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let detached = root.path().join("worktrees").join("demo").join("loose");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&detached).unwrap();
        let (project, paths) = project(root.path(), &repo);
        crate::test_git::record_dux_worktree(&paths.sessions_db_path, &project.id, &detached, None);
        let entries = crate::project_browser::classify_project_worktrees(
            &project,
            &paths,
            &[],
            &[],
            vec![git::GitWorktree {
                path: detached.clone(),
                head: Some("abcdef0".to_string()),
                branch_name: None,
                detached: true,
                ..git::GitWorktree::default()
            }],
        );
        assert_eq!(
            resolve_removal(entries, &detached),
            RemovalResolution::Removable {
                folder_gone: false,
                path: detached.canonicalize().unwrap(),
                branch: None,
                maker: ManagerMaker::Dux,
            }
        );
    }

    #[test]
    fn a_branch_is_deleted_only_when_asked_for_and_present() {
        assert_eq!(
            branch_to_delete(BranchRemoval::Delete, Some("free")),
            Some("free")
        );
        assert_eq!(branch_to_delete(BranchRemoval::Keep, Some("free")), None);
        assert_eq!(
            branch_to_delete(BranchRemoval::Delete, None),
            None,
            "a detached worktree sends nothing however the checkbox was left"
        );
        assert_eq!(branch_to_delete(BranchRemoval::Keep, None), None);
    }

    fn git_in(dir: &Path, args: &[&str]) {
        let out = crate::test_git::fixture_git()
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A real repository with one managed worktree on its own branch.
    fn real_repo(root: &Path) -> (Project, DuxPaths, PathBuf) {
        let repo = root.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_in(&repo, &["init", "--initial-branch=main"]);
        git_in(&repo, &["config", "user.email", "dux@example.com"]);
        git_in(&repo, &["config", "user.name", "dux"]);
        fs::write(repo.join("README.md"), "hi\n").unwrap();
        git_in(&repo, &["add", "."]);
        git_in(&repo, &["commit", "-m", "first"]);
        let (project, paths) = project(root, &repo);
        let worktree = paths.worktrees_root.join("demo").join("free");
        crate::test_git::add_dux_worktree(
            &repo,
            "free",
            &worktree,
            &paths.sessions_db_path,
            &project.id,
        );
        (project, paths, worktree)
    }

    fn branch_exists(repo: &Path, branch: &str) -> bool {
        crate::test_git::fixture_git()
            .arg("-C")
            .arg(repo)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .status()
            .unwrap()
            .success()
    }

    /// `git worktree add` of a new branch `branch` at `path`, made in the
    /// repository of `project`.
    fn add_worktree(project: &Project, path: &Path, branch: &str) -> PathBuf {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        git_in(
            Path::new(&project.path),
            &["worktree", "add", "-b", branch, path.to_str().unwrap()],
        );
        path.canonicalize().unwrap()
    }

    /// A worktree dux made for project `id` at `path`, recorded as dux records one.
    fn add_duxs_worktree_for(
        project: &Project,
        paths: &DuxPaths,
        id: &str,
        branch: &str,
        path: &Path,
    ) -> PathBuf {
        crate::test_git::add_dux_worktree(
            Path::new(&project.path),
            branch,
            path,
            &paths.sessions_db_path,
            id,
        )
    }

    /// The manager's row at `path`.
    fn row_at(rows: &[ManagedWorktree], path: &Path) -> ManagedWorktree {
        rows.iter()
            .find(|row| row.path == path)
            .cloned()
            .unwrap_or_else(|| panic!("{} is listed: {rows:?}", path.display()))
    }

    /// A worktree dux made that another dux project now has as its checkout is listed by the
    /// manager, saying whose checkout it is, and is never offered for removal.
    #[test]
    fn a_worktree_dux_made_that_is_another_projects_checkout_is_listed_and_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, free) = real_repo(root.path());
        let free = free.canonicalize().unwrap();
        let mut other = project.clone();
        other.id = "p2".to_string();
        other.name = "other".to_string();
        other.path = free.to_string_lossy().into_owned();
        let projects = [project.clone(), other];

        let managed = list_manageable_worktrees_with_busy(
            &project,
            &paths,
            &[],
            &projects,
            &WorktreeOps::new(),
            &[],
        )
        .unwrap();
        let unmanaged = list_unmanaged_worktrees(&project, &paths, &[], &projects).unwrap();

        let row = row_at(&managed, &free);
        assert_eq!(
            row.place,
            ManagerPlace::OtherProjectsCheckout {
                name: "other".to_string()
            }
        );
        assert!(!row.is_removable(), "{row:?}");
        assert!(
            row.note()
                .is_some_and(|note| note.plain().contains("is the checkout of project other")),
            "{row:?}"
        );
        assert!(
            unmanaged.iter().all(|entry| entry.path != free),
            "{unmanaged:?}"
        );
    }

    /// A worktree dux made under its project's former name, after the project was renamed,
    /// is listed as dux's and removed from the manager, though no agent starts in it.
    #[test]
    fn a_worktree_dux_made_under_a_renamed_projects_former_name_is_listed_and_removable() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, _) = real_repo(root.path());
        let former = add_duxs_worktree_for(
            &project,
            &paths,
            &project.id,
            "former",
            &paths.worktrees_root.join("old-name").join("former"),
        );

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = row_at(&rows, &former);
        assert_eq!(row.maker, ManagerMaker::Dux);
        assert_eq!(row.place, ManagerPlace::ElsewhereInDuxFolder);
        assert!(row.is_removable() && !row.is_adoptable(), "{row:?}");
        assert_eq!(row.note(), None);

        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &former,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        assert!(
            matches!(outcome, RemovalOutcome::Removed { .. }),
            "{outcome:?}"
        );
        assert!(!former.exists());
        assert!(!branch_exists(Path::new(&project.path), "former"));
    }

    /// A worktree dux made for another project of the same repository is listed in this
    /// project's manager as that project's, named, and not removed from here.
    #[test]
    fn a_worktree_dux_made_for_another_project_is_listed_as_its_and_not_removed_here() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, _) = real_repo(root.path());
        let store = crate::storage::SessionStore::open(&paths.sessions_db_path).unwrap();
        store
            .upsert_project(&crate::config::ProjectConfig {
                id: "project-2".to_string(),
                path: root.path().join("elsewhere").to_string_lossy().into_owned(),
                name: Some("other".to_string()),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .unwrap();
        let others = add_duxs_worktree_for(
            &project,
            &paths,
            "project-2",
            "others",
            &paths.worktrees_root.join("other").join("others"),
        );

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = row_at(&rows, &others);
        assert_eq!(row.maker, ManagerMaker::Dux);
        assert_eq!(
            row.place,
            ManagerPlace::OtherProject {
                name: "other".to_string()
            }
        );
        assert!(!row.is_removable() && !row.is_adoptable(), "{row:?}");
        assert_eq!(
            row.note().map(|note| note.plain()).as_deref(),
            Some("dux made it for project other, so remove it from that project's worktrees.")
        );

        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &others,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        assert_eq!(
            outcome,
            RemovalOutcome::NotHere(ManagerPlace::OtherProject {
                name: "other".to_string()
            })
        );
        let said = outcome_refusal_prose(&others.to_string_lossy(), &outcome)
            .unwrap()
            .plain();
        assert!(said.starts_with("Nothing was removed: "), "{said}");
        assert!(others.exists());
        assert!(branch_exists(Path::new(&project.path), "others"));
    }

    /// A worktree dux made that lies outside dux's worktree folder altogether is listed as
    /// dux's, saying why it is not removed, and a removal leaves it.
    #[test]
    fn a_worktree_dux_made_outside_its_worktree_folder_is_listed_and_kept() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, _) = real_repo(root.path());
        let outside = add_duxs_worktree_for(
            &project,
            &paths,
            &project.id,
            "outside",
            &root.path().join("moved-out").join("outside"),
        );

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = row_at(&rows, &outside);
        assert_eq!(row.maker, ManagerMaker::Dux);
        assert_eq!(row.place, ManagerPlace::OutsideDuxFolder);
        assert!(!row.is_removable(), "{row:?}");
        let note = row.note().expect("it says why it is kept").plain();
        assert!(note.contains("outside dux's worktree folder"), "{note}");

        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &outside,
            RemovalAsked::Duxs(BranchRemoval::Keep),
        )
        .unwrap();
        assert_eq!(
            outcome,
            RemovalOutcome::NotHere(ManagerPlace::OutsideDuxFolder)
        );
        assert!(outside.exists());
        assert!(
            list_unmanaged_worktrees(&project, &paths, &[], &[])
                .unwrap()
                .iter()
                .all(|entry| entry.path != outside),
            "it is listed once, as dux's"
        );
    }

    /// A worktree made inside one of dux's worktrees is never removed as
    /// dux's. Under a name dux never gave a folder (one starting with a dot) it
    /// is the person's: the manager does not list it and removes nothing. Under
    /// a plain name an older dux could have given its folder, dux cannot tell
    /// who made it: the manager lists it as such, never as dux's, and a removal
    /// asked as of dux's own worktree removes nothing, neither its folder, its
    /// files nor its branch.
    #[test]
    fn a_worktree_nested_inside_a_dux_worktree_is_never_removed_as_duxs() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, outer) = real_repo(root.path());
        let persons = add_worktree(&project, &outer.join(".worktrees").join("mine"), "mine");
        fs::write(persons.join("work.txt"), "mine\n").unwrap();
        let in_doubt = add_worktree(&project, &outer.join("feature-x"), "feature-x");
        fs::write(in_doubt.join("work.txt"), "mine too\n").unwrap();

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        assert!(
            rows.iter().all(|row| row.path != persons),
            "the person's worktree is not the manager's: {rows:?}"
        );
        let row = rows
            .iter()
            .find(|row| row.path == in_doubt)
            .unwrap_or_else(|| panic!("the worktree in doubt is listed: {rows:?}"));
        assert_eq!(
            row.maker,
            ManagerMaker::Unknown(crate::worker::MakerDoubt::InDuxFolder)
        );
        assert!(!row.is_adoptable(), "never offered as dux's to adopt");
        assert!(
            !row.offers_branch_delete(),
            "its branch is not dux's to delete"
        );

        for branch in [BranchRemoval::Delete, BranchRemoval::Keep] {
            let asked = RemovalAsked::Duxs(branch);
            let outcome = remove_managed_worktree(&project, &paths, &[], &persons, asked).unwrap();
            assert_eq!(outcome, RemovalOutcome::NotManaged);
            let outcome = remove_managed_worktree(&project, &paths, &[], &in_doubt, asked).unwrap();
            assert_eq!(outcome, RemovalOutcome::MakerUnknown, "{branch:?}");
        }
        for (worktree, branch) in [(&persons, "mine"), (&in_doubt, "feature-x")] {
            assert!(worktree.join("work.txt").exists(), "{}", worktree.display());
            assert!(branch_exists(Path::new(&project.path), branch));
        }
    }

    /// The worktrees the manager lists but never offers to remove: the
    /// person's own, and each dux cannot tell who made that it does not remove
    /// (one reached through a link, one in dux's folder under another project's
    /// name), each with who made it; never the project's checkout or a worktree
    /// dux made. A removal of any of them, however it is asked, removes nothing.
    #[test]
    fn the_persons_worktrees_and_those_of_unknown_maker_are_listed_and_never_removed() {
        use crate::worker::{MakerDoubt, WorktreeMaker};
        let root = tempfile::tempdir().unwrap();
        let (project, paths, duxs) = real_repo(root.path());
        let duxs = duxs.canonicalize().unwrap();
        let mine = add_worktree(&project, &root.path().join("mine"), "mine");
        let linked = add_worktree(&project, &root.path().join("linked"), "linked");
        let moved = paths.worktrees_root.join("demo").join("linked");
        fs::rename(&linked, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &linked).unwrap();
        let moved = moved.canonicalize().unwrap();
        let stray = add_worktree(
            &project,
            &paths.worktrees_root.join("old-name").join("stray"),
            "stray",
        );

        let listed = list_unmanaged_worktrees(&project, &paths, &[], &[]).unwrap();
        let made_by = |path: &Path| {
            listed
                .iter()
                .find(|entry| entry.path == path)
                .unwrap_or_else(|| panic!("{} is listed: {listed:?}", path.display()))
                .made_by
        };
        assert_eq!(made_by(&mine), WorktreeMaker::Person);
        assert_eq!(
            made_by(&moved),
            WorktreeMaker::Unknown(MakerDoubt::ThroughLink)
        );
        assert_eq!(
            made_by(&stray),
            WorktreeMaker::Unknown(MakerDoubt::InDuxFolder)
        );
        assert_eq!(
            listed.len(),
            3,
            "neither dux's nor the checkout: {listed:?}"
        );
        assert!(listed.iter().all(|entry| entry.path != duxs));

        for worktree in [&mine, &moved, &stray] {
            for asked in [
                RemovalAsked::MakerUnknown,
                RemovalAsked::Duxs(BranchRemoval::Delete),
            ] {
                let outcome =
                    remove_managed_worktree(&project, &paths, &[], worktree, asked).unwrap();
                assert_eq!(
                    outcome,
                    RemovalOutcome::NotManaged,
                    "{}",
                    worktree.display()
                );
            }
            assert!(worktree.is_dir(), "{}", worktree.display());
        }
        for branch in ["mine", "linked", "stray"] {
            assert!(branch_exists(Path::new(&project.path), branch), "{branch}");
        }
    }

    /// While dux cannot read its records of the worktrees it made, a worktree
    /// that looks like the person's, and one in dux's folder for the project,
    /// are listed as ones dux cannot tell who made, and are not removed.
    #[test]
    fn a_worktree_seen_while_the_records_are_unread_is_listed_as_of_unknown_maker() {
        use crate::worker::{MakerDoubt, WorktreeMaker};
        let root = tempfile::tempdir().unwrap();
        let (project, paths, duxs) = real_repo(root.path());
        let duxs = duxs.canonicalize().unwrap();
        let mine = add_worktree(&project, &root.path().join("mine"), "mine");
        fs::remove_file(&paths.sessions_db_path).unwrap();
        fs::create_dir_all(&paths.sessions_db_path).unwrap();

        let listed = list_unmanaged_worktrees(&project, &paths, &[], &[]).unwrap();
        for worktree in [&mine, &duxs] {
            let entry = listed
                .iter()
                .find(|entry| entry.path == *worktree)
                .unwrap_or_else(|| panic!("{} is listed: {listed:?}", worktree.display()));
            assert_eq!(
                entry.made_by,
                WorktreeMaker::Unknown(MakerDoubt::RecordsUnread)
            );
            let outcome = remove_managed_worktree(
                &project,
                &paths,
                &[],
                worktree,
                RemovalAsked::MakerUnknown,
            )
            .unwrap();
            assert_eq!(outcome, RemovalOutcome::NotManaged);
            assert!(worktree.is_dir());
        }
    }

    /// An older dux named a worktree's folder after its branch, slashes kept, so
    /// one of its worktrees can lie inside another. While dux records an agent in
    /// it, it is dux's and held. With no record left, dux cannot tell who made
    /// it: it is listed with its uncommitted files counted, and removed only
    /// when asked as one dux cannot tell it made, its files gone and its branch
    /// kept.
    #[test]
    fn a_nested_worktree_dux_has_no_record_of_is_removed_only_as_unknown_keeping_its_branch() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, outer) = real_repo(root.path());
        let legacy = add_worktree(&project, &outer.join("login"), "free-login/x");
        let mut agent = crate::engine::test_support::sample_session("s1", "p1", "free-login/x");
        if let Some(managed) = agent.workspace.as_managed_mut() {
            managed.worktree_path = legacy.to_string_lossy().into_owned();
        }

        let rows = list_manageable_worktrees(
            &project,
            &paths,
            std::slice::from_ref(&agent),
            &WorktreeOps::new(),
        )
        .unwrap();
        let row = rows
            .iter()
            .find(|row| row.path == legacy)
            .unwrap_or_else(|| panic!("the legacy worktree is listed: {rows:?}"));
        assert_eq!(row.attached_session_id.as_deref(), Some("s1"));
        assert_eq!(row.maker, ManagerMaker::Dux);

        fs::write(legacy.join("one.txt"), "1\n").unwrap();
        fs::write(legacy.join("two.txt"), "2\n").unwrap();
        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = rows
            .iter()
            .find(|row| row.path == legacy)
            .unwrap_or_else(|| panic!("the legacy worktree is listed: {rows:?}"));
        assert_eq!(
            row.maker,
            ManagerMaker::Unknown(crate::worker::MakerDoubt::InDuxFolder)
        );
        assert_eq!(row.dirty, DirtyState::Dirty { files: Some(2) });

        let refused = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &legacy,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        assert_eq!(refused, RemovalOutcome::MakerUnknown);
        assert!(legacy.join("one.txt").exists());
        let outcome =
            remove_managed_worktree(&project, &paths, &[], &legacy, RemovalAsked::MakerUnknown)
                .unwrap();
        assert!(
            matches!(outcome, RemovalOutcome::Removed { branch: None, .. }),
            "{outcome:?}"
        );
        assert!(!legacy.exists());
        assert!(branch_exists(Path::new(&project.path), "free-login/x"));
    }

    /// A worktree dux made whose folder is gone stays in the manager, so the
    /// registration git keeps for it can still be cleaned there.
    #[test]
    fn a_dux_worktree_whose_folder_is_gone_is_listed_and_cleaned() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        let worktree = worktree.canonicalize().unwrap();
        fs::remove_dir_all(&worktree).unwrap();

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = rows
            .iter()
            .find(|row| row.path == worktree)
            .unwrap_or_else(|| panic!("the gone worktree is listed: {rows:?}"));
        assert_eq!(row.maker, ManagerMaker::Dux);
        assert!(row.is_removable());

        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &worktree,
            RemovalAsked::Duxs(BranchRemoval::Keep),
        )
        .unwrap();
        assert!(
            matches!(outcome, RemovalOutcome::Removed { .. }),
            "{outcome:?}"
        );
        let listed = git::list_worktrees(Path::new(&project.path)).unwrap();
        assert!(
            listed.iter().all(|listed| listed.path != worktree),
            "git no longer lists it: {listed:?}"
        );
        assert!(branch_exists(Path::new(&project.path), "free"));
    }

    /// A worktree the person added by hand in dux's folder for the project,
    /// where dux puts its own, has no record of dux making it: the manager
    /// lists it as one dux cannot tell who made, never as dux's, so no agent
    /// is started in it as dux's own and its branch is never offered for
    /// deletion. It is removed only when asked as such, its branch kept; once
    /// its folder is gone, the manager lists it saying so, and its removal only
    /// unregisters it from git.
    #[test]
    fn a_worktree_added_by_hand_in_the_projects_folder_is_of_unknown_maker() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, _) = real_repo(root.path());
        let repo = Path::new(&project.path);
        let by_hand = add_worktree(
            &project,
            &paths.worktrees_root.join("demo").join("by-hand"),
            "by-hand",
        );
        fs::write(by_hand.join("work.txt"), "mine\n").unwrap();
        let gone = add_worktree(
            &project,
            &paths.worktrees_root.join("demo").join("gone"),
            "gone",
        );
        fs::remove_dir_all(&gone).unwrap();

        let rows = list_manageable_worktrees(&project, &paths, &[], &WorktreeOps::new()).unwrap();
        let row = rows
            .iter()
            .find(|row| row.path == by_hand)
            .unwrap_or_else(|| panic!("the worktree is listed: {rows:?}"));
        assert_eq!(
            row.maker,
            ManagerMaker::Unknown(crate::worker::MakerDoubt::InDuxFolder)
        );
        assert_eq!(
            row.maker_doubt(),
            Some(crate::worker::MakerDoubt::InDuxFolder)
        );
        assert!(!row.is_adoptable());
        assert!(!row.offers_branch_delete());
        let gone_row = rows
            .iter()
            .find(|row| row.path == gone)
            .unwrap_or_else(|| panic!("the worktree whose folder is gone is listed: {rows:?}"));
        assert_eq!(
            gone_row.maker,
            ManagerMaker::Unknown(crate::worker::MakerDoubt::InDuxFolder)
        );
        assert_eq!(gone_row.dirty, DirtyState::NoFolder);
        assert!(gone_row.is_removable() && !gone_row.is_adoptable());
        assert_eq!(
            gone_row.note().map(|note| note.plain()).as_deref(),
            Some(
                "Its folder is not there, so removing it only unregisters it from git, deleting \
                 git's own entry for it: nothing in your folders is touched, and its branch stays."
            )
        );
        let said =
            unknown_maker_removal_prose(&gone.to_string_lossy(), Some("gone"), &gone_row.dirty)
                .plain();
        assert!(
            said.contains("nothing in your folders is touched"),
            "{said}"
        );
        assert!(!said.contains("nothing on disk"), "{said}");
        assert!(!said.contains("move it"), "{said}");

        for asked in [
            RemovalAsked::Duxs(BranchRemoval::Delete),
            RemovalAsked::Duxs(BranchRemoval::Keep),
        ] {
            let refused = remove_managed_worktree(&project, &paths, &[], &by_hand, asked).unwrap();
            assert_eq!(refused, RemovalOutcome::MakerUnknown);
            assert!(by_hand.join("work.txt").exists());
        }
        let outcome =
            remove_managed_worktree(&project, &paths, &[], &by_hand, RemovalAsked::MakerUnknown)
                .unwrap();
        assert!(
            matches!(outcome, RemovalOutcome::Removed { branch: None, .. }),
            "{outcome:?}"
        );
        assert!(!by_hand.exists());
        assert!(branch_exists(repo, "by-hand"));

        let refused = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &gone,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        assert_eq!(refused, RemovalOutcome::MakerUnknown);
        let unregistered =
            remove_managed_worktree(&project, &paths, &[], &gone, RemovalAsked::MakerUnknown)
                .unwrap();
        assert!(
            matches!(unregistered, RemovalOutcome::Removed { branch: None, .. }),
            "{unregistered:?}"
        );
        assert!(
            git::list_worktrees(repo)
                .unwrap()
                .iter()
                .all(|worktree| worktree.path != gone),
            "git no longer lists it"
        );
        assert!(branch_exists(repo, "gone"));
    }

    /// A worktree whose uncommitted state git cannot read is never listed as
    /// clean: removal would lose whatever is in it, so it is listed as holding
    /// work and the reason dux could not check goes to dux.log.
    #[test]
    fn a_worktree_git_cannot_check_is_listed_as_holding_uncommitted_work() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        // The worktree's own link to the repository goes, so `git status` in it
        // fails while the project still lists it as a worktree.
        fs::write(worktree.join(".git"), "not a git directory\n").unwrap();
        let ops = WorktreeOps::new();
        let (listed, logged) = crate::logger::capture_for_test(|| {
            list_manageable_worktrees_with_busy(&project, &paths, &[], &[], &ops, &[])
        });
        let rows = listed.expect("the worktree is still listed");
        let row = rows
            .iter()
            .find(|row| row.path == worktree.canonicalize().unwrap())
            .expect("the worktree is listed");
        assert!(
            row.dirty.has_uncommitted_work(),
            "an unreadable worktree must never read as clean: {row:?}"
        );
        let reason = row.dirty.unchecked_reason().expect("the reason is kept");
        assert!(
            logged
                .iter()
                .any(|line| line.contains(reason) && line.contains("free")),
            "the failure names the worktree in dux.log: {logged:?}"
        );
    }

    /// A listing git cannot make, asked for by a caller that only logs the
    /// failure, carries git's whole output and writes nothing else to the log.
    #[test]
    fn a_listing_failure_for_the_log_carries_git_output_whole_and_logs_nothing_else() {
        let repo = crate::git::failure_status_tests::repo_needing_extension(
            &"y".repeat(crate::command_output::STATUS_OUTPUT_CHARS * 2),
        );
        let root = tempfile::tempdir().unwrap();
        let (project, paths) = project(root.path(), repo.path());
        let ops = WorktreeOps::new();

        let (listed, lines) = crate::logger::capture_for_test(|| {
            list_manageable_worktrees_whole_error(&project, &paths, &[], &[], &ops, &[])
        });

        let error = listed.expect_err("git cannot list the worktrees");
        assert!(
            error.contains(&"y".repeat(crate::command_output::STATUS_OUTPUT_CHARS * 2)),
            "{error}"
        );
        assert!(lines.is_empty(), "{lines:#?}");
    }

    /// A worktree git keeps failing to check is listed unchecked every round but
    /// reaches dux.log once; one that is read again and fails afresh is written again.
    #[test]
    fn a_worktree_git_keeps_failing_to_check_reaches_the_log_once() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        let linked = fs::read_to_string(worktree.join(".git")).unwrap();
        let gitdir = PathBuf::from(linked.trim().trim_start_matches("gitdir: "));
        let index = gitdir.join("index");
        let good_index = fs::read(&index).ok();
        fs::write(&index, vec![0_u8; 200]).unwrap();
        let ops = WorktreeOps::new();
        let round = || {
            crate::logger::capture_for_test(|| {
                list_manageable_worktrees_with_busy(&project, &paths, &[], &[], &ops, &[])
            })
        };

        let (first, first_lines) = round();
        let (second, second_lines) = round();
        let (_, third_lines) = round();

        for listed in [first, second] {
            let rows = listed.expect("the worktree is still listed");
            assert!(
                rows.iter()
                    .any(|row| row.dirty.unchecked_reason().is_some())
            );
        }
        assert!(!first_lines.is_empty(), "the failure was never written");
        assert!(second_lines.is_empty(), "{second_lines:#?}");
        assert!(third_lines.is_empty(), "{third_lines:#?}");

        match good_index {
            Some(bytes) => fs::write(&index, bytes).unwrap(),
            None => fs::remove_file(&index).unwrap(),
        }
        let (healed, _) = round();
        assert!(
            healed
                .expect("listed")
                .iter()
                .all(|row| row.dirty.unchecked_reason().is_none())
        );
        fs::write(&index, vec![0_u8; 200]).unwrap();
        let (_, again) = round();
        assert!(!again.is_empty(), "a failure after a good read is new");
    }

    /// A `git status` that failed with more than one line is reported as the
    /// one line a failed unpushed count's reason is: git's first `error:` or
    /// `fatal:` line, without its prefix, while dux.log keeps all of it.
    #[test]
    fn a_worktree_git_cannot_check_reports_gits_one_line() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        // Corrupt the worktree's index so `git status` prints an `error:` line
        // and then a `fatal:` one.
        let linked = fs::read_to_string(worktree.join(".git")).unwrap();
        let gitdir = PathBuf::from(linked.trim().trim_start_matches("gitdir: "));
        fs::write(gitdir.join("index"), vec![0_u8; 200]).unwrap();
        let ops = WorktreeOps::new();
        let (listed, logged) = crate::logger::capture_for_test(|| {
            list_manageable_worktrees_with_busy(&project, &paths, &[], &[], &ops, &[])
        });
        let rows = listed.expect("the worktree is still listed");
        let row = rows
            .iter()
            .find(|row| row.path == worktree.canonicalize().unwrap())
            .expect("the worktree is listed");
        let reason = row.dirty.unchecked_reason().expect("the reason is kept");
        assert_eq!(reason, "bad signature 0x00000000");
        assert!(
            logged
                .iter()
                .any(|line| line.contains("error: bad signature 0x00000000")
                    && line.contains("fatal:")),
            "the log keeps git's whole error: {logged:?}"
        );
    }

    #[test]
    fn removing_a_worktree_without_the_branch_keeps_the_branch() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        let repo = PathBuf::from(&project.path);
        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &worktree,
            RemovalAsked::Duxs(BranchRemoval::Keep),
        )
        .unwrap();
        assert!(matches!(
            outcome,
            RemovalOutcome::Removed { branch: None, .. }
        ));
        assert!(!worktree.exists(), "the worktree directory must be gone");
        assert!(branch_exists(&repo, "free"), "the branch must survive");
    }

    #[test]
    fn removing_a_worktree_with_the_branch_deletes_the_branch() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        let repo = PathBuf::from(&project.path);
        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &[],
            &worktree,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        let RemovalOutcome::Removed {
            branch: Some(branch),
            ..
        } = outcome
        else {
            panic!("expected a removal that touched the branch, got {outcome:?}");
        };
        assert_eq!(branch.name, "free");
        assert_eq!(branch.deletion, git::BranchDeletion::Deleted);
        assert!(!worktree.exists());
        assert!(!branch_exists(&repo, "free"), "the branch must be gone");
    }

    #[test]
    fn removing_an_attached_worktree_is_refused_and_touches_nothing() {
        let root = tempfile::tempdir().unwrap();
        let (project, paths, worktree) = real_repo(root.path());
        let sessions = vec![session(&worktree)];
        let outcome = remove_managed_worktree(
            &project,
            &paths,
            &sessions,
            &worktree,
            RemovalAsked::Duxs(BranchRemoval::Delete),
        )
        .unwrap();
        assert_eq!(outcome, RemovalOutcome::Attached);
        assert!(worktree.exists(), "the attached worktree must survive");
        assert!(branch_exists(Path::new(&project.path), "free"));
    }

    #[test]
    fn the_report_says_what_happened_to_the_branch() {
        let kept = removal_report("/tmp/wt", None);
        assert!(!kept.warning);
        assert!(
            kept.message.contains("you did not ask for it"),
            "a kept branch is kept BY CHOICE here, not by provenance: {}",
            kept.message
        );

        let deleted = removal_report(
            "/tmp/wt",
            Some(&BranchOutcome {
                name: "free".to_string(),
                deletion: git::BranchDeletion::Deleted,
            }),
        );
        assert!(!deleted.warning);
        assert!(deleted.message.contains("deleted its branch \"free\""));

        let gone = removal_report(
            "/tmp/wt",
            Some(&BranchOutcome {
                name: "free".to_string(),
                deletion: git::BranchDeletion::AlreadyGone,
            }),
        );
        assert!(!gone.warning);
        assert!(gone.message.contains("was already gone"));

        let refused = removal_report(
            "/tmp/wt",
            Some(&BranchOutcome {
                name: "free".to_string(),
                deletion: git::BranchDeletion::Refused {
                    reason: "error: cannot delete branch 'free' used by worktree".to_string(),
                },
            }),
        );
        assert!(refused.warning, "a surviving branch is not a clean success");
        assert!(refused.message.contains("still there"));
        assert!(
            refused.message.contains("git branch -D 'free'"),
            "the report names the way out: {}",
            refused.message
        );
    }

    #[test]
    fn leftover_folder_prose_matches_display_and_in_the_way_gives_one_instruction() {
        let leftover = git::LeftoverWorktreeFolder {
            path: PathBuf::from("/tmp/wt/stuck"),
            leftovers: vec!["a".into(), "b".into()],
            more: 1,
            in_manager: true,
            kept_branches: vec![git::KeptBranch {
                name: "feat".into(),
                oid: Some("1234567".into()),
                provenance: None,
            }],
            gone_branches: vec!["old".into()],
            unchecked_branches: vec![("chk".into(), "raw git err".into())],
            git_error: "dir not empty".into(),
        };
        assert_eq!(
            leftover_folder_prose(&leftover).plain(),
            leftover.to_string()
        );
        assert!(!leftover.to_string().contains("raw git err"));

        let already_instructed = in_the_way_prose(
            Path::new("/tmp/wt/stuck"),
            &crate::engine::KeptReason::AlreadyInstructs(
                "standalone agent \"a\" runs in it; delete that agent first".into(),
            ),
        )
        .plain();
        assert_eq!(
            already_instructed
                .matches("Remove it from the worktree manager")
                .count(),
            0,
            "typed AlreadyInstructs must not append a second instruction regardless of wording: \
             {already_instructed}"
        );
        assert_eq!(
            already_instructed.matches("/tmp/wt/stuck").count(),
            1,
            "{already_instructed}"
        );

        let needs_instruction = in_the_way_prose(
            Path::new("/tmp/wt/stuck"),
            &crate::engine::KeptReason::NeedsInstruction("an agent is being created in it".into()),
        )
        .plain();
        assert_eq!(
            needs_instruction
                .matches("Remove it from the worktree manager once that has finished.")
                .count(),
            1,
            "{needs_instruction}"
        );
        assert_eq!(
            needs_instruction.matches("/tmp/wt/stuck").count(),
            1,
            "{needs_instruction}"
        );

        // Even if NeedsInstruction text contains words like "; try again", the
        // variant decides, not a word search.
        let variant_decides = in_the_way_prose(
            Path::new("/tmp/wt/stuck"),
            &crate::engine::KeptReason::NeedsInstruction(
                "a task named '; try again' is running in it".into(),
            ),
        )
        .plain();
        assert_eq!(
            variant_decides
                .matches("Remove it from the worktree manager once that has finished.")
                .count(),
            1,
            "{variant_decides}"
        );

        let same_folder_occupant = crate::engine::Occupant::Agent {
            id: "a1".into(),
            label: "solo".into(),
            directory: "/tmp/wt/stuck".into(),
            kind: crate::model::AgentWorkspaceKind::Folder,
            exact: true,
        }
        .reason_for(Path::new("/tmp/wt/stuck"));
        let occupied_sentence =
            in_the_way_prose(Path::new("/tmp/wt/stuck"), &same_folder_occupant).plain();
        assert_eq!(
            occupied_sentence.matches("/tmp/wt/stuck").count(),
            1,
            "same-folder occupant must not name the path twice: {occupied_sentence}"
        );
        assert_eq!(
            occupied_sentence
                .matches("Remove it from the worktree manager")
                .count(),
            0,
            "occupant reason already instructs: {occupied_sentence}"
        );
    }

    #[test]
    fn occupied_in_the_way_prose_keeps_occupant_name_and_folder_as_chips() {
        use crate::prose::ProseSegment;
        let folder = Path::new("/tmp/wt/stuck");
        let agent_reason = crate::engine::Occupant::Agent {
            id: "a1".into(),
            label: "solo".into(),
            directory: "/tmp/wt/stuck".into(),
            kind: crate::model::AgentWorkspaceKind::Folder,
            exact: true,
        }
        .reason_for(folder);
        let prose = in_the_way_prose(folder, &agent_reason);
        assert!(
            prose.segments().contains(&ProseSegment::Name {
                name: "/tmp/wt/stuck".into(),
                quoted: false,
            }),
            "folder must be a chip segment: {:?}",
            prose.segments()
        );
        assert!(
            prose.segments().contains(&ProseSegment::Name {
                name: "solo".into(),
                quoted: true,
            }),
            "occupant name must be a chip segment: {:?}",
            prose.segments()
        );
    }

    #[test]
    fn outcome_refusal_prose_names_folder_once_and_gives_one_fitting_instruction() {
        let folder = Path::new("/tmp/wt/x");
        let project_busy = RemovalOutcome::Busy {
            reason: crate::engine::Occupant::Project {
                name: "p".into(),
                path: "/tmp/wt/x".into(),
            }
            .reason_for(folder),
        };
        let project_sentence = outcome_refusal_prose("/tmp/wt/x", &project_busy)
            .expect("busy refusal")
            .plain();
        assert_eq!(
            project_sentence.matches("/tmp/wt/x").count(),
            1,
            "{project_sentence}"
        );
        assert!(
            !project_sentence.contains("Try again once it has stopped"),
            "project occupant already instructs: {project_sentence}"
        );
        let path_pos = project_sentence.find("/tmp/wt/x").expect("path present");
        if let Some(here_pos) = project_sentence.find("here") {
            assert!(
                path_pos < here_pos,
                "must never say 'here' before naming the path: {project_sentence}"
            );
        }

        let agent_busy = RemovalOutcome::Busy {
            reason: crate::engine::Occupant::Agent {
                id: "a1".into(),
                label: "a".into(),
                directory: "/tmp/wt/x/sub".into(),
                kind: crate::model::AgentWorkspaceKind::Managed,
                exact: false,
            }
            .reason_for(folder),
        };
        let agent_sentence = outcome_refusal_prose("/tmp/wt/x", &agent_busy)
            .expect("busy refusal")
            .plain();
        assert!(
            !agent_sentence.contains("Try again once it has stopped"),
            "agent occupant already instructs: {agent_sentence}"
        );

        let process_busy = RemovalOutcome::Busy {
            reason: crate::engine::Occupant::Process("a terminal open in it").reason_for(folder),
        };
        let process_sentence = outcome_refusal_prose("/tmp/wt/x", &process_busy)
            .expect("busy refusal")
            .plain();
        assert!(
            process_sentence.contains("Try again once it has stopped"),
            "process occupant needs stop instruction: {process_sentence}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn standalone_processes_in_worktree_and_subfolder_name_both_places() {
        use std::os::unix::process::CommandExt;

        let tmp = tempfile::tempdir().unwrap();
        // The kernel reports a process's folder resolved, so the worktree is
        // spelled resolved when the temporary folder sits behind a symbolic
        // link.
        let wt = tmp.path().canonicalize().unwrap().join("wt");
        let sub = wt.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let spawn_sleep = |dir: &Path| {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30").current_dir(dir);
            // SAFETY: setsid is async-signal-safe and allocates nothing.
            unsafe {
                cmd.pre_exec(|| {
                    rustix::process::setsid().map_err(std::io::Error::from)?;
                    Ok(())
                });
            }
            cmd.spawn().unwrap()
        };
        let mut child_root = spawn_sleep(&wt);
        let mut child_sub = spawn_sleep(&sub);
        let registry = crate::process_sessions::AgentProcessRegistry::default();
        registry.register_standalone(
            "sa-root",
            crate::process_sessions::ProcessSession::started_now(child_root.id()),
            &wt,
        );
        registry.register_standalone(
            "sa-sub",
            crate::process_sessions::ProcessSession::started_now(child_sub.id()),
            &sub,
        );

        let manager = standalone_processes_in_the_way_prose(&registry, &wt)
            .expect("standalone processes must keep worktree");

        let _ = child_root.kill();
        let _ = child_root.wait();
        let _ = child_sub.kill();
        let _ = child_sub.wait();

        let short_sub = crate::home_path::shorten_home(&sub);
        let plain = manager.plain();
        assert!(
            plain.contains(&format!("started in it and {short_sub}")),
            "must keep 'it' alongside the subfolder when processes started in both: {plain}"
        );
        assert!(
            manager
                .segments()
                .contains(&crate::prose::ProseSegment::Name {
                    name: short_sub,
                    quoted: false,
                }),
            "subfolder must be a chip: {:?}",
            manager.segments()
        );
    }

    /// How a late removal ended reads as sentences, whether the reason is a
    /// sentence of its own or a clause.
    #[test]
    fn a_late_removal_that_did_not_finish_reads_as_sentences() {
        let worktree = Path::new("/work/otter");
        let sentence = late_removal_status(
            worktree,
            Err(RemovalError::InTheWay(crate::prose::Prose::from(
                "A program still runs in it.",
            ))),
        )
        .message;
        assert_eq!(
            sentence,
            "The worktree at /work/otter answers again, and dux did not finish removing it. \
             A program still runs in it. Open the worktree manager to see what is left."
        );
        let clause = late_removal_status(
            worktree,
            Err(RemovalError::Failed("git could not remove it".to_string())),
        )
        .message;
        assert_eq!(
            clause,
            "The worktree at /work/otter answers again, and dux did not finish removing it. \
             git could not remove it. Open the worktree manager to see what is left."
        );
    }
}
