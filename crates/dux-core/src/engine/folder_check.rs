//! Whether an agent's folder is still what dux last found it, asked by git in
//! the same background work as a git command that writes there or whose answer
//! dux keeps. git walks up from a folder that is no longer a repository's top
//! level, so without this a write meant for a worktree that was removed would
//! land in the checkout that holds its path.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use crate::git::FolderRepoStatus;
use crate::model::{AgentSession, AgentWorkspaceKind};
use crate::prose::Prose;
use crate::worker::WorkerEvent;

/// What git must find at one agent's folder before dux runs git there, and
/// where a verdict found stale is reported.
#[derive(Clone, Debug)]
pub struct FolderCheck {
    session_id: String,
    agent: String,
    folder: PathBuf,
    kind: AgentWorkspaceKind,
    /// The checkout of the project a worktree the person made must share its
    /// git common directory with; `None` when the project is unknown.
    project: Option<PathBuf>,
    /// Where the corrected verdict goes: the engine's own worker channel.
    report: Option<Sender<WorkerEvent>>,
    /// Why dux cannot confirm a managed agent's worktree is the one it made, so the check
    /// refuses without asking git; `None` when nothing says so.
    unconfirmed: Option<super::WorktreeUnconfirmed>,
}

impl PartialEq for FolderCheck {
    /// The same question about the same folder, wherever its answer is reported.
    fn eq(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.agent == other.agent
            && self.folder == other.folder
            && self.kind == other.kind
            && self.project == other.project
            && self.unconfirmed == other.unconfirmed
    }
}

impl Eq for FolderCheck {}

impl std::hash::Hash for FolderCheck {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.session_id.hash(state);
        self.agent.hash(state);
        self.folder.hash(state);
        self.kind.hash(state);
        self.project.hash(state);
        self.unconfirmed.hash(state);
    }
}

impl FolderCheck {
    /// The check for `session`'s folder; `project` is the checkout of its
    /// project, which only a worktree the person made is compared with.
    pub(crate) fn new(session: &AgentSession, project: Option<PathBuf>) -> Self {
        Self {
            session_id: session.id.clone(),
            agent: session.display_label(),
            folder: PathBuf::from(session.directory()),
            kind: session.workspace.kind(),
            project,
            report: None,
            unconfirmed: None,
        }
    }

    /// This check, refusing without asking git because dux cannot confirm the agent's
    /// worktree is the one it made, for `why`.
    pub(crate) fn refusing_as(mut self, why: super::WorktreeUnconfirmed) -> Self {
        self.unconfirmed = Some(why);
        self
    }

    /// Why the delete dialog does not look in the folder, while dux cannot confirm the agent's
    /// worktree is the one it made.
    pub(crate) fn unlooked(&self) -> Option<crate::delete_agent_prose::NotLooked> {
        self.unconfirmed
            .map(|why| crate::delete_agent_prose::NotLooked {
                folder: crate::home_path::shorten_home(&self.folder),
                why: why.unlooked(),
            })
    }

    /// Whether git finds the folder a work tree's top level in the repository of the
    /// project's checkout, and that repository lists a worktree at the folder's path.
    /// Blocking: it runs git.
    pub(crate) fn worktree_of_its_project(&self) -> bool {
        let Some(common) = crate::git::top_level_common_dir(&self.folder) else {
            return false;
        };
        let Some(project) = self.project.as_deref() else {
            return false;
        };
        crate::git::work_tree_identity(project).is_some_and(|(_, projects)| projects == common)
            && matches!(
                crate::git::listed_worktree_at(project, &self.folder),
                Ok(Some(_))
            )
    }

    /// This check, reporting a stale verdict on `tx` as the engine's probe would.
    pub(crate) fn reporting_to(mut self, tx: Sender<WorkerEvent>) -> Self {
        self.report = Some(tx);
        self
    }

    /// The folder this check asks about.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Ask git whether the folder is still a work tree's top level, and for a
    /// worktree the person made one of its project's repository. Otherwise the
    /// verdict this kind keeps is reported to the engine, and the refusal says
    /// in this kind's words that dux did not `doing` ("push", "stage the file").
    ///
    /// # Errors
    ///
    /// The refusal, when git finds anything else at the folder.
    pub fn confirm(&self, doing: impl Into<Prose>) -> Result<(), FolderRefused> {
        if let Some(why) = self.unconfirmed {
            return Err(FolderRefused(why.write_refusal(
                &self.agent,
                doing.into(),
                &self.folder,
            )));
        }
        let looked = std::time::Instant::now();
        if self.holds() {
            // A confirmation is a look too: no look that began before it may
            // put back what it found before.
            self.report(FolderRepoStatus::WorkingRepo, looked);
            return Ok(());
        }
        let status = self.classify();
        if let Some(verdict) = self.verdict(status) {
            self.report(verdict, looked);
        }
        Err(FolderRefused(self.refusal(doing.into(), status)))
    }

    /// Report `status`, found by a look that began at `looked`, to the engine.
    fn report(&self, status: FolderRepoStatus, looked: std::time::Instant) {
        if let Some(tx) = &self.report {
            let _ = tx.send(WorkerEvent::FolderRepoStatusReady {
                session_id: self.session_id.clone(),
                status,
                looked,
                probe: None,
            });
        }
    }

    /// One `rev-parse` in the folder, and for a worktree the person made one in
    /// its project.
    fn holds(&self) -> bool {
        let Some(common) = crate::git::top_level_common_dir(&self.folder) else {
            return false;
        };
        match self.kind {
            AgentWorkspaceKind::Managed | AgentWorkspaceKind::Folder => true,
            AgentWorkspaceKind::External => self
                .project
                .as_deref()
                .and_then(crate::git::work_tree_identity)
                .is_some_and(|(_, projects)| projects == common),
        }
    }

    /// What is at the folder, asked as this kind's probe asks; never a
    /// repository verdict, because the check above has just failed.
    fn classify(&self) -> FolderRepoStatus {
        let status = match self.kind {
            AgentWorkspaceKind::Managed | AgentWorkspaceKind::Folder => {
                crate::git::folder_repo_status(&self.folder)
            }
            AgentWorkspaceKind::External => match &self.project {
                Some(project) => crate::git::external_worktree_status(&self.folder, project),
                None => FolderRepoStatus::Indeterminate,
            },
        };
        match status {
            // The folder changed between the two looks: fail closed.
            FolderRepoStatus::WorkingRepo => FolderRepoStatus::Indeterminate,
            other => other,
        }
    }

    /// The verdict this kind keeps for `status`: a managed working copy's is
    /// only whether it is there, so only its absence is kept.
    fn verdict(&self, status: FolderRepoStatus) -> Option<FolderRepoStatus> {
        match self.kind {
            AgentWorkspaceKind::Managed => (status == FolderRepoStatus::Missing).then_some(status),
            AgentWorkspaceKind::Folder | AgentWorkspaceKind::External => Some(status),
        }
    }

    fn refusal(&self, doing: Prose, status: FolderRepoStatus) -> Prose {
        let folder = &self.folder;
        let state = match self.kind {
            AgentWorkspaceKind::Managed => match status {
                FolderRepoStatus::Missing => {
                    crate::working_copy::missing_working_copy_prose(folder)
                }
                FolderRepoStatus::Indeterminate => {
                    crate::working_copy::unreachable_working_copy_prose(folder)
                }
                FolderRepoStatus::WorkingRepo
                | FolderRepoStatus::InsideRepoRootedElsewhere
                | FolderRepoStatus::NoRepo
                | FolderRepoStatus::Unprobed => {
                    crate::working_copy::managed_not_a_worktree_prose(folder)
                }
            },
            AgentWorkspaceKind::Folder => {
                crate::working_copy::quiet_reason_prose(status, folder, AgentWorkspaceKind::Folder)
                    .unwrap_or_else(|| Prose::new().text(status.quiet_reason()))
            }
            AgentWorkspaceKind::External => {
                let project_gone = status == FolderRepoStatus::Indeterminate
                    && self.project.as_deref().is_some_and(|project| {
                        crate::git::directory_presence(project)
                            == crate::git::DirectoryPresence::Missing
                    });
                match (project_gone, &self.project) {
                    (true, Some(project)) => {
                        crate::working_copy::project_gone_prose(folder, project)
                    }
                    _ => crate::working_copy::external_worktree_state_prose(folder, status)
                        .unwrap_or_else(|| Prose::new().text(status.quiet_reason())),
                }
            }
        };
        crate::working_copy::folder_check_refusal(&self.agent, doing, state)
    }
}

/// What dux did not do when git did not confirm an agent's folder is a
/// worktree of project `project`: give its processes the project's variables.
pub(crate) fn adding_project_variables(project: &str) -> Prose {
    Prose::new()
        .text("add the variables of project ")
        .quoted(project)
}

/// Why dux ran nothing in an agent's folder: it is not what dux last found.
#[derive(Debug)]
pub struct FolderRefused(Prose);

impl FolderRefused {
    /// The refusal of git work in `folder`, which no agent dux knows works
    /// in: dux did not `doing` there.
    pub(crate) fn no_agent_at(folder: &Path, doing: &str) -> Self {
        Self(
            Prose::new()
                .text(format!("dux did not {doing}: no agent dux knows works in "))
                .name(crate::home_path::shorten_home(folder))
                .text(" any more, so git ran nothing there. Select the agent again and try again."),
        )
    }

    /// The sentence, with the folder as a name chip.
    pub fn prose(&self) -> &Prose {
        &self.0
    }

    /// The sentence, given up.
    pub fn into_prose(self) -> Prose {
        self.0
    }
}

impl std::fmt::Display for FolderRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.plain())
    }
}

impl std::error::Error for FolderRefused {}

impl From<FolderRefused> for crate::status_text::StatusText {
    fn from(refused: FolderRefused) -> Self {
        refused.0.into()
    }
}

impl From<FolderRefused> for crate::git::Refusal {
    fn from(refused: FolderRefused) -> Self {
        Self::prose(refused.0)
    }
}

#[cfg(test)]
impl FolderCheck {
    /// A check that `folder` is a work tree's top level, for agent `session_id`
    /// in a working copy dux made, reporting nowhere.
    pub(crate) fn top_level_for_test(session_id: &str, folder: &Path) -> Self {
        Self {
            session_id: session_id.to_string(),
            agent: session_id.to_string(),
            folder: folder.to_path_buf(),
            kind: AgentWorkspaceKind::Managed,
            project: None,
            report: None,
            unconfirmed: None,
        }
    }
}
