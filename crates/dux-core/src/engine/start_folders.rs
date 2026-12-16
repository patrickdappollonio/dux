//! The agents and projects whose folder did not answer while dux started, and
//! what becomes of them when it answers.

use crate::folder_wait::{Late, LateAnswer};
use crate::model::SessionStatus;
use crate::project_browser::{LateProject, ProjectLook};
use crate::prose::Prose;
use crate::worker::WorkerEvent;

use super::conversations::SaidMark;
use super::{Command, Engine, EventReaction};

/// The prefix of the name of the message that an agent's folder did not
/// answer at the start, followed by the agent's id.
const AGENT_NOTICE_PREFIX: &str = "start_folder_silent:agent:";
/// The same for a project, followed by the project's id.
const PROJECT_NOTICE_PREFIX: &str = "start_folder_silent:project:";
/// The same for a folder an unfinished deletion removes, followed by the folder.
const REMOVAL_NOTICE_PREFIX: &str = "start_folder_silent:removal:";

/// The folders a start of dux is still waiting to hear from.
#[derive(Debug, Default)]
pub struct StartFolders {
    projects: Vec<LateProject>,
    agents: Vec<(String, LateAnswer<bool>)>,
    /// The folders of deletions the last run left unfinished, by folder.
    removals: Vec<(String, LateAnswer<()>)>,
    /// Whether the folders of those deletions were asked about.
    removals_asked: bool,
    /// Whether finishing those deletions waits for a folder to answer.
    removals_wait: bool,
}

impl StartFolders {
    /// What a start begins with: the projects whose folder did not answer.
    pub fn new(projects: Vec<LateProject>) -> Self {
        Self {
            projects,
            ..Self::default()
        }
    }
}

/// A folder that answered after the start went on without it.
#[derive(Debug)]
pub enum StartFolderAnswer {
    /// An agent's folder.
    Agent {
        /// The agent's id.
        session_id: String,
        /// Whether the folder is there.
        exists: bool,
    },
    /// A project's folder.
    Project {
        /// The project's id.
        project_id: String,
        /// What reading the folder found.
        look: ProjectLook,
    },
}

impl Engine {
    /// Note that the folder of agent `session_id` did not answer while dux
    /// started, and say so.
    pub(super) fn await_agent_start_folder(&mut self, session_id: &str, answer: LateAnswer<bool>) {
        self.start_folders
            .agents
            .push((session_id.to_string(), answer));
        let Some(session) = self.session_by_id(session_id) else {
            return;
        };
        let sentence = silent_opening(session.directory(), "agent", &session.display_label()).text(
            " while dux started, so dux shows the agent as stopped and did not reopen it. \
                 Check that the drive or network share it is on is connected; the agent \
                 comes back by itself once its folder answers.",
        );
        self.say_once(
            &format!("{AGENT_NOTICE_PREFIX}{session_id}"),
            SaidMark::Elsewhere,
            sentence,
        );
    }

    /// Say which projects' folders did not answer while dux started.
    pub(super) fn say_silent_project_folders(&mut self) {
        let silent: Vec<(String, String, String)> = self
            .start_folders
            .projects
            .iter()
            .filter_map(|late| {
                self.projects
                    .iter()
                    .find(|project| project.id == late.project_id)
                    .map(|project| {
                        (
                            project.id.clone(),
                            project.path.clone(),
                            project.name.clone(),
                        )
                    })
            })
            .collect();
        for (id, path, name) in silent {
            let sentence = silent_opening(&path, "project", &name).text(
                " while dux started, so dux does not know its branch yet. Check that the drive \
                 or network share it is on is connected; the project updates by itself once \
                 its folder answers.",
            );
            self.say_once(
                &format!("{PROJECT_NOTICE_PREFIX}{id}"),
                SaidMark::Elsewhere,
                sentence,
            );
        }
    }

    /// Whether dux is still waiting to hear from the folder of agent
    /// `session_id` since it started.
    pub(super) fn awaits_agent_start_folder(&self, session_id: &str) -> bool {
        self.start_folders
            .agents
            .iter()
            .any(|(id, _)| id == session_id)
    }

    /// Whether the start is still waiting to hear from a folder.
    #[cfg(test)]
    pub(super) fn start_folders_wait_for_tests(&self) -> bool {
        !self.start_folders.agents.is_empty()
            || !self.start_folders.projects.is_empty()
            || !self.start_folders.removals.is_empty()
    }

    /// Finish the deletions the last run left unfinished, once every folder the
    /// start knows of and every folder those deletions remove has answered: finishing
    /// one asks about all of them on this thread.
    pub(super) fn resume_pending_removals_once_folders_answer(&mut self) {
        if !self.start_folders.removals_asked
            && self.start_folders.agents.is_empty()
            && self.start_folders.projects.is_empty()
        {
            self.start_folders.removals_asked = true;
            self.ask_about_removal_folders();
        }
        let silent = !self.start_folders.agents.is_empty()
            || !self.start_folders.projects.is_empty()
            || !self.start_folders.removals.is_empty();
        self.start_folders.removals_wait = silent;
        if silent {
            return;
        }
        self.resume_pending_worktree_removals();
        self.resume_pending_folder_removals();
    }

    /// Ask about the folder of each deletion the last run left unfinished, and
    /// say which did not answer.
    fn ask_about_removal_folders(&mut self) {
        let mut folders: Vec<String> = self
            .session_store
            .load_pending_worktree_removals()
            .unwrap_or_default()
            .into_iter()
            .map(|row| row.managed.worktree_path)
            .chain(
                self.session_store
                    .load_pending_folder_removals()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|row| row.path),
            )
            .collect();
        folders.sort();
        folders.dedup();
        let asked = crate::folder_wait::ask_each(
            folders.iter().map(std::path::PathBuf::from).collect(),
            crate::folder_wait::START_WAIT,
            |folder| drop(crate::worktree_ops::path_key(folder)),
        );
        for (folder, asked) in folders.into_iter().zip(asked) {
            let crate::folder_wait::Asked::Waiting(answer) = asked else {
                continue;
            };
            let sentence = Prose::new()
                .text("The folder ")
                .name(folder.clone())
                .text(format!(
                    " did not answer within {} seconds while dux started, so dux has not \
                     finished the deletions it left unfinished when it last quit. Check that \
                     the drive or network share it is on is connected; dux finishes them once \
                     the folder answers.",
                    crate::folder_wait::START_WAIT.as_secs()
                ));
            self.say_once(
                &format!("{REMOVAL_NOTICE_PREFIX}{folder}"),
                SaidMark::Elsewhere,
                sentence,
            );
            self.start_folders.removals.push((folder, answer));
        }
    }

    /// Hand each folder that answered since the start went on without it to
    /// the engine as a [`WorkerEvent::StartFolderAnswered`]; the tick supplies the clock.
    pub fn poll_start_folders(&mut self) {
        let mut answered_removals = Vec::new();
        self.start_folders
            .removals
            .retain(|(folder, answer)| match answer.take() {
                Late::Waiting => true,
                Late::Answered(()) | Late::Never => {
                    answered_removals.push(folder.clone());
                    false
                }
            });
        for folder in answered_removals {
            self.withdraw_notice(&format!("{REMOVAL_NOTICE_PREFIX}{folder}"));
        }
        let mut answers = Vec::new();
        self.start_folders
            .agents
            .retain(|(session_id, answer)| match answer.take() {
                Late::Waiting => true,
                Late::Answered(exists) => {
                    answers.push(StartFolderAnswer::Agent {
                        session_id: session_id.clone(),
                        exists,
                    });
                    false
                }
                Late::Never => {
                    crate::logger::warn(&format!(
                        "the look at agent {session_id}'s folder ended without an answer"
                    ));
                    false
                }
            });
        self.start_folders
            .projects
            .retain(|late| match late.answer.take() {
                Late::Waiting => true,
                Late::Answered(look) => {
                    answers.push(StartFolderAnswer::Project {
                        project_id: late.project_id.clone(),
                        look,
                    });
                    false
                }
                Late::Never => {
                    crate::logger::warn(&format!(
                        "the look at project {}'s folder ended without an answer",
                        late.project_id
                    ));
                    false
                }
            });
        for answer in answers {
            let _ = self
                .worker_tx
                .send(WorkerEvent::StartFolderAnswered(answer));
        }
        if self.start_folders.removals_wait {
            self.resume_pending_removals_once_folders_answer();
        }
    }

    /// Make the agent or project whose folder answered what the start would have
    /// made it: its status, its branch, and the tabs a startup reopen brings back.
    pub(super) fn start_folder_answered(
        &mut self,
        answer: StartFolderAnswer,
    ) -> Vec<EventReaction> {
        match answer {
            StartFolderAnswer::Agent { session_id, exists } => {
                self.withdraw_notice(&format!("{AGENT_NOTICE_PREFIX}{session_id}"));
                self.agent_start_folder_answered(
                    &session_id,
                    if exists {
                        SessionStatus::Detached
                    } else {
                        SessionStatus::Exited
                    },
                )
            }
            StartFolderAnswer::Project { project_id, look } => {
                self.withdraw_notice(&format!("{PROJECT_NOTICE_PREFIX}{project_id}"));
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
                    project.path_missing = look.missing;
                    project.current_branch = look.current_branch;
                    if project.leading_branch.is_none() {
                        project.leading_branch = look.leading_branch;
                    }
                }
                Vec::new()
            }
        }
    }

    fn agent_start_folder_answered(
        &mut self,
        session_id: &str,
        status: SessionStatus,
    ) -> Vec<EventReaction> {
        if self
            .session_by_id(session_id)
            .is_none_or(|session| session.status == SessionStatus::Active)
        {
            return Vec::new();
        }
        if self.mark_session_status(session_id, status) {
            self.update_pr_sync_sessions();
        }
        if status == SessionStatus::Exited {
            return Vec::new();
        }
        let tabs: Vec<_> = self
            .auto_reopen_candidates()
            .into_iter()
            .filter(|tab| tab.session_id == session_id)
            .collect();
        let mut reactions = Vec::new();
        for tab in tabs {
            let Some(request) = self.auto_reopen_launch_request(&tab, (24, 80)) else {
                continue;
            };
            reactions.push(
                self.apply(Command::DispatchAgentLaunch {
                    request: Box::new(request),
                })
                .unwrap_or_else(|err| {
                    EventReaction::Status(super::StatusUpdate::error(format!("{err:#}")))
                }),
            );
        }
        reactions
    }
}

/// "The folder <folder> of <kind> <name> did not answer within N seconds".
fn silent_opening(folder: &str, kind: &str, name: &str) -> Prose {
    Prose::new()
        .text("The folder ")
        .name(folder.to_string())
        .text(format!(" of {kind} "))
        .name(name.to_string())
        .text(format!(
            " did not answer within {} seconds",
            crate::folder_wait::START_WAIT.as_secs()
        ))
}
