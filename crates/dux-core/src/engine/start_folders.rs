//! The agents and projects whose folder did not answer while dux started, and
//! what becomes of them when it answers.

use crate::folder_wait::{Asked, Late, LateAnswer};
use crate::model::SessionStatus;
use crate::project_browser::{LateProject, ProjectLook};
use crate::prose::Prose;
use crate::worker::WorkerEvent;

use super::auto_reopen::AutoReopenTab;
use super::{Engine, EventReaction};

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
    removals: Vec<(String, LateAnswer<bool>)>,
    /// The tabs of agents whose folder answered late that the startup reopen
    /// brings back, for the surface to start as its own start does.
    reopens: Vec<AutoReopenTab>,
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
        let reopens = self
            .auto_reopen_candidates()
            .iter()
            .any(|tab| tab.session_id == session_id);
        self.start_folders
            .agents
            .push((session_id.to_string(), answer));
        let Some(session) = self.session_by_id(session_id) else {
            return;
        };
        let opening = silent_opening(session.directory(), "agent", &session.display_label());
        let sentence = if reopens {
            opening.text(
                " while dux started, so dux shows the agent as stopped and has not reopened it. \
                 Check that the drive or network share it is on is connected; its tabs reopen \
                 by themselves once its folder answers.",
            )
        } else {
            opening.text(
                " while dux started, so dux shows the agent as stopped. Check that the drive or \
                 network share it is on is connected before you start it.",
            )
        };
        self.warn_this_run(&format!("{AGENT_NOTICE_PREFIX}{session_id}"), sentence);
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
                 or network share it is on is connected; the project reads its branch by \
                 itself once its folder answers.",
            );
            self.warn_this_run(&format!("{PROJECT_NOTICE_PREFIX}{id}"), sentence);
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

    /// The folders of the deletions the last run left unfinished, each once.
    pub(super) fn pending_removal_folders(&self) -> Vec<String> {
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
        folders
    }

    /// Keep the folders of unfinished deletions that did not answer while dux
    /// started, `looked` answering `folders` in order, and say which.
    pub(super) fn await_removal_start_folders(
        &mut self,
        folders: Vec<String>,
        looked: Vec<Asked<bool>>,
    ) {
        for (folder, asked) in folders.into_iter().zip(looked) {
            let Asked::Waiting(answer) = asked else {
                continue;
            };
            let sentence = Prose::new()
                .text("The folder ")
                .name(folder.clone())
                .text(format!(
                    " did not answer within {} seconds while dux started, so dux has not \
                     finished deleting what it left unfinished there when it last quit. Check \
                     that the drive or network share it is on is connected; dux finishes once \
                     the folder answers.",
                    crate::folder_wait::START_WAIT.as_secs()
                ));
            self.warn_this_run(&format!("{REMOVAL_NOTICE_PREFIX}{folder}"), sentence);
            self.start_folders.removals.push((folder, answer));
        }
    }

    /// Whether the unfinished deletion of `folder` waits for it to answer.
    pub(super) fn removal_waits_for_its_folder(&self, folder: &str) -> bool {
        self.start_folders
            .removals
            .iter()
            .any(|(waiting, _)| waiting == folder)
    }

    /// Finish the deletions the last run left unfinished, but for those whose
    /// folder has not answered.
    pub(super) fn resume_pending_removals_at_start(&mut self) {
        self.resume_pending_worktree_removals();
        self.resume_pending_folder_removals();
    }

    /// Adopt what reading each of `late` finds once it answers, as for a project
    /// whose folder answered after the start.
    pub(super) fn read_projects_later(&mut self, late: Vec<LateProject>) {
        self.start_folders.projects.extend(late);
    }

    /// The tabs of agents whose folder answered after the start that the
    /// startup reopen brings back, for the surface to start as its start does.
    pub fn take_late_reopens(&mut self) -> Vec<AutoReopenTab> {
        std::mem::take(&mut self.start_folders.reopens)
    }

    /// Hand each folder that answered since the start went on without it to
    /// the engine as a [`WorkerEvent::StartFolderAnswered`], and finish the
    /// deletions whose folder answered. Reads nothing from disk; the tick
    /// supplies the clock.
    pub fn poll_start_folders(&mut self) {
        let mut answered_removals = Vec::new();
        self.start_folders
            .removals
            .retain(|(folder, answer)| match answer.take() {
                Late::Waiting => true,
                Late::Answered(_) | Late::Never => {
                    answered_removals.push(folder.clone());
                    false
                }
            });
        for folder in answered_removals {
            self.withdraw_notice(&format!("{REMOVAL_NOTICE_PREFIX}{folder}"));
            self.resume_pending_worktree_removals_in(|row| row == folder);
            self.resume_pending_folder_removals_in(|row| row == folder);
        }
        let mut answers = Vec::new();
        let mut never_agents = Vec::new();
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
                    never_agents.push(session_id.clone());
                    false
                }
            });
        let mut never_projects = Vec::new();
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
                    never_projects.push(late.project_id.clone());
                    false
                }
            });
        for session_id in never_agents {
            self.agent_start_folder_never_answered(&session_id);
        }
        for project_id in never_projects {
            self.project_start_folder_never_answered(&project_id);
        }
        for answer in answers {
            let _ = self
                .worker_tx
                .send(WorkerEvent::StartFolderAnswered(answer));
        }
    }

    /// The look at agent `session_id`'s folder ended without an answer: the
    /// agent stays stopped, and the message says so instead of promising a reopen.
    fn agent_start_folder_never_answered(&mut self, session_id: &str) {
        crate::logger::warn(&format!(
            "the look at agent {session_id}'s folder ended without an answer"
        ));
        let name = format!("{AGENT_NOTICE_PREFIX}{session_id}");
        self.withdraw_notice(&name);
        let Some(session) = self.session_by_id(session_id) else {
            return;
        };
        let sentence = Prose::new()
            .text("dux could not finish looking at the folder ")
            .name(session.directory().to_string())
            .text(" of agent ")
            .name(session.display_label())
            .text(
                ", so the agent stays stopped and does not reopen by itself. Check that the \
                 drive or network share it is on is connected before you start it.",
            );
        self.warn_this_run(&name, sentence);
    }

    /// The look at project `project_id`'s folder ended without an answer: it
    /// keeps what dux knew of it, and the message says how to look again.
    fn project_start_folder_never_answered(&mut self, project_id: &str) {
        crate::logger::warn(&format!(
            "the look at project {project_id}'s folder ended without an answer"
        ));
        let name = format!("{PROJECT_NOTICE_PREFIX}{project_id}");
        self.withdraw_notice(&name);
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
        else {
            return;
        };
        let sentence = Prose::new()
            .text("dux could not finish looking at the folder ")
            .name(project.path.clone())
            .text(" of project ")
            .name(project.name.clone())
            .text(
                ", so dux does not know its branch. Check that the drive or network share it \
                 is on is connected, then reload the config to look again.",
            );
        self.warn_this_run(&name, sentence);
    }

    /// Make the agent or project whose folder answered what the start would have
    /// made it: its status, its branch, and the tabs a startup reopen brings back.
    pub(super) fn start_folder_answered(&mut self, answer: StartFolderAnswer) -> EventReaction {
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
                );
            }
            StartFolderAnswer::Project { project_id, look } => {
                self.withdraw_notice(&format!("{PROJECT_NOTICE_PREFIX}{project_id}"));
                let mut learned = None;
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
                    project.path_missing = look.missing;
                    project.current_branch = look.current_branch;
                    if project.leading_branch.is_none() {
                        project.leading_branch.clone_from(&look.leading_branch);
                        learned = look.leading_branch;
                    }
                }
                // Saved as a start saves the leading branch it read.
                if let Some(branch) = learned
                    && let Err(err) = self
                        .session_store
                        .update_project_leading_branch(&project_id, &branch)
                {
                    crate::logger::error(&format!(
                        "could not save the leading branch of project {project_id}: {err:#}"
                    ));
                }
            }
        }
        EventReaction::Nothing
    }

    fn agent_start_folder_answered(&mut self, session_id: &str, status: SessionStatus) {
        if self
            .session_by_id(session_id)
            .is_none_or(|session| session.status == SessionStatus::Active)
        {
            return;
        }
        if self.mark_session_status(session_id, status) {
            self.update_pr_sync_sessions();
        }
        if status == SessionStatus::Exited {
            return;
        }
        let tabs: Vec<AutoReopenTab> = self
            .auto_reopen_candidates()
            .into_iter()
            .filter(|tab| tab.session_id == session_id)
            .collect();
        self.start_folders.reopens.extend(tabs);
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::engine::test_support::{sample_standalone_session, test_engine};
    use crate::engine::{ConversationRuntime, Engine};
    use crate::folder_wait::{LateAnswer, Silenced};
    use crate::ids::TabId;
    use crate::model::SessionStatus;
    use crate::statusline::StatusTone;

    /// Whether an agent's tabs come back at startup.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Reopens {
        Yes,
        No,
    }

    /// A standalone agent `id` in `root/id`, a folder made silent, whose first
    /// tab the startup reopen brings back as `reopens` says.
    fn agent_on_a_silent_drive(
        engine: &mut Engine,
        id: &str,
        root: &Path,
        reopens: Reopens,
    ) -> (PathBuf, Silenced) {
        let folder = root.join(id);
        std::fs::create_dir_all(&folder).unwrap();
        let mut session = sample_standalone_session(id, &folder.to_string_lossy());
        session.auto_reopen_enabled = reopens == Reopens::Yes;
        engine
            .tabs_wanted_running
            .insert(TabId::new(session.slot_tab_id.clone()));
        engine.session_store.upsert_session(&session).unwrap();
        engine.sessions.push(session);
        (folder.clone(), crate::folder_wait::silence(&folder))
    }

    /// The one-time message about `id`'s folder, while no surface has shown it.
    fn notice_about(engine: &Engine, id: &str) -> Option<crate::engine::StatusUpdate> {
        engine
            .unsaid_notices()
            .into_iter()
            .find(|notice| notice.message.contains(&format!("{id}-title")))
    }

    /// Hand every answer that came to the engine until `done`, failing after
    /// ten seconds.
    fn poll_until(engine: &mut Engine, what: &str, done: impl Fn(&Engine) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(engine) {
            assert!(Instant::now() < deadline, "{what}");
            engine.poll_start_folders();
            while let Ok(event) = engine.worker_rx.try_recv() {
                let _ = engine.process_worker_event(event);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A message that a folder did not answer is about that start only: a
    /// restart, shown or not, does not bring it back.
    #[test]
    fn a_message_that_a_folder_did_not_answer_is_gone_after_a_restart() {
        let (mut engine, tmp) = test_engine();
        let (_folder, silenced) =
            agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"), Reopens::No);
        engine.normalize_restored_sessions();
        assert!(notice_about(&engine, "far").is_some());
        drop(silenced);

        engine.conversations = ConversationRuntime::restored(&engine.session_store);
        assert!(notice_about(&engine, "far").is_none());
    }

    /// The message about an agent whose folder did not answer promises a
    /// reopen only for an agent the start would have reopened, and asks the
    /// person to check the drive as a warning.
    #[test]
    fn the_message_promises_a_reopen_only_where_one_will_happen() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let root = tmp.path().join("drive");
        let (_, _keeps) = agent_on_a_silent_drive(&mut engine, "keeps", &root, Reopens::Yes);
        let (_, _stays) = agent_on_a_silent_drive(&mut engine, "stays", &root, Reopens::No);
        engine.normalize_restored_sessions();

        let keeps = notice_about(&engine, "keeps").expect("said for the reopening agent");
        assert_eq!(keeps.tone, StatusTone::Warning, "{keeps:?}");
        assert!(
            keeps.message.contains("reopen by themselves"),
            "{}",
            keeps.message
        );
        let stays = notice_about(&engine, "stays").expect("said for the other agent");
        assert_eq!(stays.tone, StatusTone::Warning, "{stays:?}");
        assert!(!stays.message.contains("reopen"), "{}", stays.message);
        assert!(stays.message.contains("network share"), "{}", stays.message);
    }

    /// A folder that answers late that it is gone leaves its agent exited,
    /// as the start would have, and reopens nothing.
    #[test]
    fn a_late_answer_that_the_folder_is_gone_reopens_nothing() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let (folder, silenced) =
            agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"), Reopens::Yes);
        engine.normalize_restored_sessions();
        std::fs::remove_dir(&folder).unwrap();
        drop(silenced);
        poll_until(&mut engine, "the folder's answer never landed", |engine| {
            !engine.awaits_agent_start_folder("far")
        });
        assert_eq!(
            engine.session_by_id("far").map(|session| session.status),
            Some(SessionStatus::Exited)
        );
        assert_eq!(engine.take_late_reopens(), Vec::new());
        assert!(notice_about(&engine, "far").is_none());
    }

    /// A folder whose look ends without an answer leaves its agent stopped,
    /// and the message stops promising that it reopens.
    #[test]
    fn a_look_that_never_answers_leaves_the_agent_stopped_and_says_so() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let (_, _silenced) =
            agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"), Reopens::Yes);
        engine.await_agent_start_folder("far", LateAnswer::never());
        assert!(
            notice_about(&engine, "far")
                .expect("said")
                .message
                .contains("reopen by themselves")
        );
        engine.poll_start_folders();
        assert!(!engine.awaits_agent_start_folder("far"));
        assert_eq!(engine.take_late_reopens(), Vec::new());
        let said = notice_about(&engine, "far").expect("said again").message;
        assert!(said.contains("does not reopen by itself"), "{said}");
    }

    /// A project whose folder answers late that it is gone is shown missing,
    /// as the start would have shown it.
    #[test]
    fn a_late_answer_that_a_project_is_gone_shows_it_missing() {
        let (mut engine, tmp) = test_engine();
        let dead = tmp.path().join("drive").join("repo");
        std::fs::create_dir_all(&dead).unwrap();
        let config = crate::config::ProjectConfig {
            id: "p-dead".to_string(),
            path: dead.to_string_lossy().into_owned(),
            name: Some("dead".to_string()),
            default_provider: None,
            leading_branch: None,
            auto_reopen_agents: None,
            startup_command: None,
            env: std::collections::BTreeMap::new(),
        };
        let silenced = crate::folder_wait::silence(&dead);
        let (projects, late) = crate::project_browser::load_projects_at_start(
            &[config],
            &std::collections::HashMap::new(),
            &engine.config,
        );
        assert!(!projects[0].path_missing);
        engine.projects = projects;
        engine.start_folders = super::StartFolders::new(late);
        engine.say_silent_project_folders();
        std::fs::remove_dir(&dead).unwrap();
        drop(silenced);
        poll_until(&mut engine, "the project's answer never landed", |engine| {
            engine.projects[0].path_missing
        });
        assert!(
            !engine
                .unsaid_notices()
                .iter()
                .any(|notice| notice.message.contains("did not answer"))
        );
    }
}
