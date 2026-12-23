//! The folders of agents, projects and unfinished deletions dux has asked about
//! and not heard from yet, and what becomes of each when it answers.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::folder_wait::{FolderLead, Late, Look, Looks, Place, SILENT_AFTER, START_WAIT};
use crate::model::SessionStatus;
use crate::project_browser::{LateProject, ProjectLook};
use crate::prose::Prose;
use crate::storage::{ClaimLook, UnsettledWorktree, UntippedBranch, WorktreeLook, WorktreeState};
use crate::worker::WorkerEvent;

use super::auto_reopen::AutoReopenTab;
use super::{Engine, EventReaction};

/// The prefix of the name of the message that an agent's folder does not
/// answer, followed by the agent's id.
const AGENT_NOTICE_PREFIX: &str = "start_folder_silent:agent:";
/// The same for a project, followed by the project's id.
const PROJECT_NOTICE_PREFIX: &str = "start_folder_silent:project:";
/// The same for a folder an unfinished deletion removes, followed by the folder.
const REMOVAL_NOTICE_PREFIX: &str = "start_folder_silent:removal:";

/// What the agents' folders get of a start's wait when the projects used it up,
/// enough for a folder on a healthy disk.
const LAST_LOOKS_WAIT: Duration = Duration::from_millis(250);

/// Whether the person has been told that a folder does not answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Said {
    Yes,
    NotYet,
}

/// A folder dux waits to hear from, for the agent or deletion named `of`.
#[derive(Debug)]
struct Awaited {
    of: String,
    look: Look<Place>,
    said: Said,
}

/// The branches recorded for one worktree, each with the commit it points at
/// when git answered for it.
type BranchTips = Vec<(UntippedBranch, Option<String>)>;

/// The reads of branch tips under way, by worktree.
static TIP_LOOKS: Looks<PathBuf, BranchTips> = Looks::new();

/// The questions to git what it lists at the path a create claimed, by repository and
/// path; `None` when git did not answer.
static CLAIM_LOOKS: Looks<(PathBuf, PathBuf), Option<ClaimLook>> = Looks::new();

/// The looks at the folders of worktree records a removal left, by path; `None` when the
/// folder could not be read or is no folder.
static REMOVAL_LOOKS: Looks<PathBuf, Option<WorktreeLook>> = Looks::new();

/// The folders dux is still waiting to hear from.
#[derive(Debug, Default)]
pub struct StartFolders {
    /// When the start stops waiting for folders; `None` until it first asks.
    deadline: Option<Instant>,
    projects: Vec<(LateProject, Said)>,
    /// The projects no longer waited for at the folder their message names,
    /// whose message is still to be taken back.
    projects_moved: Vec<String>,
    agents: Vec<Awaited>,
    /// The folders of deletions the last run left unfinished, by folder.
    removals: Vec<Awaited>,
    /// The branch tips an upgrade of the database still needs.
    tips: Vec<Look<BranchTips>>,
    /// The worktree records a removal left without saying how it ended, each with
    /// the look at its folder that settles it.
    unsettled: Vec<(UnsettledWorktree, Look<Option<WorktreeLook>>)>,
    /// The records of creates that did not say how they ended, each with the question
    /// to git that settles it and whether dux.log says git has not answered.
    claims: Vec<(UnsettledWorktree, Look<Option<ClaimLook>>, Said)>,
    /// The holds of each project's worktree records against what git lists, under way.
    holds: Vec<Look<()>>,
    /// The tabs of agents whose folder answered late that the startup reopen
    /// brings back, for the surface to start as its own start does.
    reopens: Vec<AutoReopenTab>,
}

impl StartFolders {
    /// When this start stops waiting for folders, its first caller beginning the wait.
    pub(crate) fn deadline(&mut self) -> Instant {
        *self
            .deadline
            .get_or_insert_with(|| Instant::now() + START_WAIT)
    }

    /// Adopt what reading each of `late` finds once it answers, in place of an
    /// earlier read of the same project.
    pub(crate) fn await_projects(&mut self, late: Vec<LateProject>) {
        for late in late {
            let said = match self.stop_awaiting_project(&late.project_id) {
                Some((path, said)) if path == late.path => said,
                Some(_) | None => Said::NotYet,
            };
            self.projects.push((late, said));
        }
    }

    /// Stop waiting for project `project_id`, which a reload read at once.
    pub(crate) fn project_answered(&mut self, project_id: &str) {
        self.stop_awaiting_project(project_id);
    }

    /// Stop waiting for the folder of `project_id`, answering where it was and
    /// whether its silence was said; a message said goes at the next poll.
    fn stop_awaiting_project(&mut self, project_id: &str) -> Option<(PathBuf, Said)> {
        let at = self
            .projects
            .iter()
            .position(|(waiting, _)| waiting.project_id == project_id)?;
        let (waiting, said) = self.projects.remove(at);
        if said == Said::Yes {
            self.projects_moved.push(waiting.project_id);
        }
        Some((waiting.path, said))
    }
}

/// A folder that answered after dux went on without it.
#[derive(Debug)]
pub enum StartFolderAnswer {
    /// An agent's folder.
    Agent {
        /// The agent's id.
        session_id: String,
        /// Where the folder leads.
        lead: FolderLead,
    },
    /// A project's folder.
    Project {
        /// The project's id.
        project_id: String,
        /// What reading the folder found.
        look: ProjectLook,
    },
}

/// The status of an agent that does not run, by where its folder leads.
fn status_at_rest(lead: &FolderLead) -> SessionStatus {
    match lead {
        FolderLead::Real(_) => SessionStatus::Detached,
        FolderLead::NoSuchFolder | FolderLead::Unreadable(_) => SessionStatus::Exited,
    }
}

impl Engine {
    /// Give every restored agent the status its folder calls for, whether one moved,
    /// within what is left of the start's wait; the tick takes what comes later.
    pub(super) fn look_at_start_folders(&mut self) -> bool {
        self.save_project_folders();
        // Every managed worktree is inside the one, and every folder dux creates for a
        // standalone agent inside the other, so their links are learned once here.
        let _ = crate::folder_wait::look(&self.paths.worktrees_root);
        let _ = crate::folder_wait::look(&self.standalone_agents_root());
        let looks: Vec<(String, String, Look<Place>)> = self
            .sessions
            .iter()
            .map(|session| {
                let written = session.directory().to_string();
                let look = crate::folder_wait::look(Path::new(&written));
                (session.id.clone(), written, look)
            })
            .collect();
        let removals: Vec<Awaited> = self
            .pending_removal_folders()
            .into_iter()
            .map(|folder| Awaited {
                look: crate::folder_wait::look(Path::new(&folder)),
                of: folder,
                said: Said::NotYet,
            })
            .collect();
        let deadline = self
            .start_folders
            .deadline()
            .max(Instant::now() + LAST_LOOKS_WAIT);
        let mut moved = false;
        for (id, written, look) in looks {
            if let Late::Answered(place) = look.wait_until(deadline) {
                moved |= self.mark_session_status(&id, status_at_rest(&place.lead));
                self.learn_real_folder(written, place.lead);
            } else {
                moved |= self.mark_session_status(&id, SessionStatus::Detached);
                self.await_agent_folder(&id, look);
            }
        }
        for awaited in removals {
            if matches!(awaited.look.wait_until(deadline), Late::Waiting) {
                self.start_folders.removals.push(awaited);
            }
        }
        self.read_branch_tips();
        self.look_at_unsettled_worktrees();
        self.hold_worktree_records();
        moved
    }

    /// Begin holding the worktree records of each project whose folder is there against
    /// what git lists of its repository, one repository per thread.
    fn hold_worktree_records(&mut self) {
        let db = &self.paths.sessions_db_path;
        let ops = self.worktree_ops();
        let tx = &self.worker_tx;
        let holds = self
            .projects
            .iter()
            .filter(|project| !project.path_missing)
            .map(|project| crate::worktree_manager::look_at_records_later(db, project, ops, tx))
            .collect();
        self.start_folders.holds = holds;
    }

    /// Learn, once at start, which agents' worktrees an earlier look found replaced by a
    /// folder dux cannot confirm it made; the looks and the branch-sync passes tell the rest,
    /// and each branch-sync plan holds memory to the records. A read that fails is logged
    /// once, and no managed agent's worktree is in reach until a branch-sync plan reads them.
    pub(crate) fn learn_replaced_worktrees(&mut self) {
        match self.session_store.agents_with_replaced_worktrees() {
            Ok(agents) => {
                for agent in agents {
                    if self
                        .session_by_id(&agent)
                        .is_some_and(|session| session.workspace.as_managed().is_some())
                    {
                        self.replaced_worktrees.insert(agent);
                    }
                }
            }
            Err(err) => {
                self.replaced_worktrees_unread = true;
                crate::logger::warn(&format!(
                    "could not read which agents' worktrees a look found replaced, so dux works \
                     in no agent's worktree it made until a branch-sync plan reads them: {err:#}"
                ));
            }
        }
    }

    /// Begin settling each worktree record a create or a removal left unsettled: a
    /// create's by asking git what it lists at its path, a removal's by looking at its
    /// folder; the tick records what each finds.
    fn look_at_unsettled_worktrees(&mut self) {
        let records = match self.session_store.unsettled_worktree_records() {
            Ok(records) => records,
            Err(err) => {
                crate::logger::warn(&format!(
                    "could not read which worktree records a create or removal left \
                     unsettled: {err:#}"
                ));
                return;
            }
        };
        for record in records {
            match record.state {
                WorktreeState::Creating => self.ask_git_of_claim(record),
                WorktreeState::NotMade
                | WorktreeState::Present
                | WorktreeState::Removing
                | WorktreeState::Removed
                | WorktreeState::Gone => {
                    let path = PathBuf::from(&record.path);
                    let look = REMOVAL_LOOKS.ask(&path.clone(), move || {
                        crate::leftover_folders::worktree_look(&path)
                    });
                    self.start_folders.unsettled.push((record, look));
                }
            }
        }
    }

    /// Ask git what it lists at the path the create of `record` claimed; without the
    /// project's checkout git cannot be asked, and the record stays creating.
    fn ask_git_of_claim(&mut self, record: UnsettledWorktree) {
        let Some(repo) = record.project_path.clone() else {
            crate::logger::warn(&format!(
                "could not ask git whether it made the worktree at {}: its record names no \
                 project checkout, so it stays creating",
                record.path
            ));
            return;
        };
        let key = (PathBuf::from(repo), PathBuf::from(&record.path));
        let look = CLAIM_LOOKS.ask(&key.clone(), move || {
            let (repo, path) = key;
            crate::agent_job::look_at_claim(&repo, &path)
        });
        self.start_folders.claims.push((record, look, Said::NotYet));
    }

    /// Settle each unsettled worktree record whose look answered: a removal's by
    /// whether its folder is there and is the one recorded, a create's by what git lists; a git that does not
    /// answer leaves the record creating, which dux.log says once, and says once more
    /// when git answers with an error after that, or that dux could not ask when the
    /// question never ran.
    fn take_unsettled_worktrees(&mut self) {
        let mut answered = Vec::new();
        self.start_folders
            .unsettled
            .retain(|(record, look)| match look.take() {
                Late::Waiting => true,
                Late::Answered(Some(found)) => {
                    answered.push((record.removal, found));
                    false
                }
                Late::Answered(None) | Late::Never => false,
            });
        for (mark, found) in answered {
            if let Err(err) = self.session_store.settle_removed_worktree(mark, found) {
                crate::logger::warn(&format!(
                    "could not settle a worktree record left unsettled: {err:#}"
                ));
            }
        }
        let mut settled = Vec::new();
        self.start_folders
            .claims
            .retain_mut(|(record, look, said)| match look.take() {
                Late::Waiting => {
                    if *said == Said::NotYet && look.is_silent() {
                        *said = Said::Yes;
                        crate::logger::warn(&format!(
                            "git has not said whether it made the worktree at {}, so its \
                             record stays creating",
                            record.path
                        ));
                    }
                    true
                }
                Late::Answered(Some(found)) => {
                    settled.push((record.id, found));
                    false
                }
                Late::Answered(None) => {
                    crate::logger::warn(&format!(
                        "git {} whether it made the worktree at {}, so its record stays \
                         creating",
                        match said {
                            Said::NotYet => "could not say",
                            Said::Yes => "answered at last, with an error,",
                        },
                        record.path
                    ));
                    false
                }
                Late::Never => {
                    crate::logger::warn(&format!(
                        "dux could not ask git whether it made the worktree at {}, so its \
                         record stays creating",
                        record.path
                    ));
                    false
                }
            });
        for (id, found) in settled {
            if let Err(err) = self.session_store.settle_claimed_worktree(id, &found) {
                crate::logger::warn(&format!(
                    "could not settle a worktree record left unsettled: {err:#}"
                ));
            }
        }
    }

    fn await_agent_folder(&mut self, session_id: &str, look: Look<Place>) {
        self.start_folders.agents.push(Awaited {
            of: session_id.to_string(),
            look,
            said: Said::NotYet,
        });
    }

    /// Save where the folder of each project dux has heard from leads.
    fn save_project_folders(&mut self) {
        let heard: Vec<(String, FolderLead)> = self
            .projects
            .iter()
            .filter(|project| {
                !self
                    .start_folders
                    .projects
                    .iter()
                    .any(|(late, _)| late.project_id == project.id)
            })
            .filter_map(|project| {
                crate::folder_wait::known(Path::new(&project.path))
                    .map(|place| (project.path.clone(), place.lead))
            })
            .collect();
        for (path, lead) in heard {
            self.learn_real_folder(path, lead);
        }
    }

    /// Say that the folder of agent `session_id` does not answer.
    fn say_agent_folder_is_silent(&mut self, session_id: &str) {
        let reopens = self
            .tabs_allowed_to_reopen()
            .iter()
            .any(|tab| tab.session_id == session_id);
        let Some(session) = self.session_by_id(session_id) else {
            return;
        };
        let opening = silent_opening(session.directory(), "agent", &session.display_label());
        let sentence = if reopens {
            opening.text(
                ", so dux shows the agent as stopped and has not reopened it. Check that the \
                 drive or network share it is on is connected; its tabs reopen by themselves \
                 once its folder answers.",
            )
        } else {
            opening.text(
                ", so dux shows the agent as stopped. Check that the drive or network share it \
                 is on is connected before you start it.",
            )
        };
        self.warn_this_run(&format!("{AGENT_NOTICE_PREFIX}{session_id}"), sentence);
    }

    /// Say that the folder of project `project_id` does not answer.
    fn say_project_folder_is_silent(&mut self, project_id: &str) {
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == project_id)
        else {
            return;
        };
        let unknown = if project.current_branch.is_empty() {
            ", so dux does not know its branch yet"
        } else {
            ", so dux shows the branch it last knew"
        };
        let sentence = silent_opening(&project.path, "project", &project.name)
            .text(unknown)
            .text(
                ". Check that the drive or network share it is on is connected; the project \
                 reads its branch by itself once its folder answers.",
            );
        self.warn_this_run(&format!("{PROJECT_NOTICE_PREFIX}{project_id}"), sentence);
    }

    /// Say that the folder of an unfinished deletion does not answer.
    fn say_removal_folder_is_silent(&mut self, folder: &str) {
        let sentence = Prose::new()
            .text("The folder ")
            .name(folder.to_string())
            .text(format!(
                " did not answer within {} seconds, so dux has not finished deleting what it \
                 left unfinished there when it last quit. Check that the drive or network \
                 share it is on is connected; dux finishes once the folder answers.",
                SILENT_AFTER.as_secs()
            ));
        self.warn_this_run(&format!("{REMOVAL_NOTICE_PREFIX}{folder}"), sentence);
    }

    /// Whether dux is still waiting to hear from the folder of agent
    /// `session_id` since it started.
    pub(super) fn awaits_agent_start_folder(&self, session_id: &str) -> bool {
        self.start_folders
            .agents
            .iter()
            .any(|awaited| awaited.of == session_id)
    }

    /// Whether dux is still waiting to hear from a folder.
    #[cfg(test)]
    pub(crate) fn start_folders_wait_for_tests(&self) -> bool {
        !self.start_folders.agents.is_empty()
            || !self.start_folders.projects.is_empty()
            || !self.start_folders.removals.is_empty()
            || !self.start_folders.tips.is_empty()
            || !self.start_folders.unsettled.is_empty()
            || !self.start_folders.claims.is_empty()
            || !self.start_folders.holds.is_empty()
    }

    /// The folders of the deletions the last run left unfinished, each once.
    fn pending_removal_folders(&self) -> Vec<String> {
        let worktrees = self
            .session_store
            .load_pending_worktree_removals()
            .unwrap_or_else(|err| {
                crate::logger::error(&format!(
                    "could not read the unfinished worktree deletions, so the start waits for none of their folders: {err:#}"
                ));
                Vec::new()
            });
        let others = self
            .session_store
            .load_pending_folder_removals()
            .unwrap_or_else(|err| {
                crate::logger::error(&format!(
                    "could not read the unfinished folder deletions, so the start waits for none of their folders: {err:#}"
                ));
                Vec::new()
            });
        let mut folders: Vec<String> = worktrees
            .into_iter()
            .map(|row| row.managed.worktree_path)
            .chain(others.into_iter().map(|row| row.path))
            .collect();
        folders.sort();
        folders.dedup();
        folders
    }

    /// Whether the unfinished deletion of `folder` waits for it to answer.
    pub(super) fn removal_waits_for_its_folder(&self, folder: &str) -> bool {
        self.start_folders
            .removals
            .iter()
            .any(|awaited| awaited.of == folder)
    }

    /// Finish the deletions the last run left unfinished, but for those whose
    /// folder has not answered.
    pub(super) fn resume_pending_removals_at_start(&mut self) {
        self.resume_pending_worktree_removals();
        self.resume_pending_folder_removals();
    }

    /// Begin reading where the branches point that an upgrade of the database
    /// recorded without asking git, one worktree per thread.
    fn read_branch_tips(&mut self) {
        let untipped = match self.session_store.branches_without_a_tip() {
            Ok(untipped) => untipped,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read which branches still need their commit: {err:#}"
                ));
                return;
            }
        };
        let mut by_worktree: std::collections::BTreeMap<PathBuf, Vec<UntippedBranch>> =
            std::collections::BTreeMap::new();
        for branch in untipped {
            by_worktree
                .entry(PathBuf::from(&branch.worktree))
                .or_default()
                .push(branch);
        }
        self.start_folders.tips = by_worktree
            .into_iter()
            .map(|(worktree, branches)| {
                TIP_LOOKS.ask(&worktree, move || {
                    branches
                        .into_iter()
                        .map(|branch| {
                            let tip = branch.read_tip();
                            (branch, tip)
                        })
                        .collect()
                })
            })
            .collect();
        if self.start_folders.tips.is_empty() {
            self.session_store.note_branch_tips_read();
        }
    }

    /// Record the branch tips that came, and that the upgrade is over once all have.
    fn take_branch_tips(&mut self) {
        if self.start_folders.tips.is_empty() {
            return;
        }
        let mut came = Vec::new();
        self.start_folders.tips.retain(|look| match look.take() {
            Late::Waiting => true,
            Late::Answered(tips) => {
                came.extend(tips);
                false
            }
            Late::Never => false,
        });
        for (branch, tip) in came {
            let Some(tip) = tip else { continue };
            if let Err(err) = self.session_store.record_first_branch_tip(&branch, &tip) {
                crate::logger::error(&format!(
                    "could not save where branch {} points: {err:#}",
                    branch.name
                ));
                continue;
            }
            if let Some(entry) = self
                .branch_histories
                .get_mut(&branch.session_id)
                .and_then(|entries| entries.iter_mut().find(|entry| entry.name == branch.name))
                && entry.tip.is_none()
            {
                entry.tip = Some(tip);
            }
        }
        if self.start_folders.tips.is_empty() {
            self.session_store.note_branch_tips_read();
        }
    }

    /// The tabs of agents whose folder answered after the start that the
    /// startup reopen brings back, for the surface to start as its start does.
    pub fn take_late_reopens(&mut self) -> Vec<AutoReopenTab> {
        std::mem::take(&mut self.start_folders.reopens)
    }

    /// Apply what came from each folder dux went on without, and say which have
    /// gone silent. Asks no folder anything; the tick supplies the clock.
    pub fn poll_start_folders(&mut self) {
        let _quiet = crate::folder_wait::ask_nothing();
        self.take_branch_tips();
        self.take_unsettled_worktrees();
        // A hold writes its records itself; what is left is to stop waiting for it.
        self.start_folders
            .holds
            .retain(|look| matches!(look.take(), Late::Waiting));
        self.take_removal_folders();
        self.take_agent_folders();
        self.take_project_folders();
    }

    fn take_removal_folders(&mut self) {
        let mut answered = Vec::new();
        let mut silent = Vec::new();
        self.start_folders
            .removals
            .retain_mut(|awaited| match awaited.look.take() {
                Late::Waiting => {
                    if awaited.went_silent() {
                        silent.push(awaited.of.clone());
                    }
                    true
                }
                Late::Answered(_) | Late::Never => {
                    answered.push((awaited.of.clone(), awaited.said));
                    false
                }
            });
        for folder in silent {
            self.say_removal_folder_is_silent(&folder);
        }
        for (folder, said) in answered {
            if said == Said::Yes {
                self.withdraw_notice(&format!("{REMOVAL_NOTICE_PREFIX}{folder}"));
            }
            self.resume_pending_worktree_removals_in(|row| row == folder);
            self.resume_pending_folder_removals_in(|row| row == folder);
        }
    }

    fn take_agent_folders(&mut self) {
        let Self {
            start_folders,
            sessions,
            ..
        } = self;
        let mut answered = Vec::new();
        let mut never = Vec::new();
        let mut silent = Vec::new();
        let mut deleted = Vec::new();
        start_folders.agents.retain_mut(|awaited| {
            if !sessions.iter().any(|session| session.id == awaited.of) {
                if awaited.said == Said::Yes {
                    deleted.push(awaited.of.clone());
                }
                return false;
            }
            match awaited.look.take() {
                Late::Waiting => {
                    if awaited.went_silent() {
                        silent.push(awaited.of.clone());
                    }
                    true
                }
                Late::Answered(place) => {
                    answered.push((awaited.of.clone(), place.lead, awaited.said));
                    false
                }
                Late::Never => {
                    never.push(awaited.of.clone());
                    false
                }
            }
        });
        for session_id in deleted {
            self.withdraw_notice(&format!("{AGENT_NOTICE_PREFIX}{session_id}"));
        }
        for session_id in silent {
            self.say_agent_folder_is_silent(&session_id);
        }
        for session_id in never {
            self.agent_start_folder_never_answered(&session_id);
        }
        for (session_id, lead, said) in answered {
            if said == Said::Yes {
                self.withdraw_notice(&format!("{AGENT_NOTICE_PREFIX}{session_id}"));
            }
            let _ =
                self.worker_tx
                    .send(WorkerEvent::StartFolderAnswered(StartFolderAnswer::Agent {
                        session_id,
                        lead,
                    }));
        }
    }

    fn take_project_folders(&mut self) {
        let Self {
            start_folders,
            projects,
            ..
        } = self;
        let mut answered = Vec::new();
        let mut never = Vec::new();
        let mut silent = Vec::new();
        let mut answers_again = std::mem::take(&mut start_folders.projects_moved);
        start_folders.projects.retain_mut(|(late, said)| {
            if !projects.iter().any(|project| project.id == late.project_id) {
                if *said == Said::Yes {
                    answers_again.push(late.project_id.clone());
                }
                return false;
            }
            match late.answer.take() {
                Late::Waiting => {
                    // git can hang where the folder itself answered, so a long
                    // read asks the folder again; only its silence is said.
                    if late.answer.is_silent() {
                        crate::folder_wait::look_again_after(&late.path, SILENT_AFTER);
                    }
                    let is_silent = crate::folder_wait::silent_folder_holding(&late.path).is_some();
                    match (is_silent, *said) {
                        (true, Said::NotYet) => {
                            *said = Said::Yes;
                            silent.push(late.project_id.clone());
                        }
                        (false, Said::Yes) => {
                            *said = Said::NotYet;
                            answers_again.push(late.project_id.clone());
                        }
                        (true, Said::Yes) | (false, Said::NotYet) => {}
                    }
                    true
                }
                Late::Answered(look) => {
                    if *said == Said::Yes {
                        answers_again.push(late.project_id.clone());
                    }
                    answered.push((late.project_id.clone(), look));
                    false
                }
                Late::Never => {
                    never.push(late.project_id.clone());
                    false
                }
            }
        });
        for project_id in answers_again {
            self.withdraw_notice(&format!("{PROJECT_NOTICE_PREFIX}{project_id}"));
        }
        for project_id in silent {
            self.say_project_folder_is_silent(&project_id);
        }
        for project_id in never {
            self.project_start_folder_never_answered(&project_id);
        }
        for (project_id, look) in answered {
            let _ = self.worker_tx.send(WorkerEvent::StartFolderAnswered(
                StartFolderAnswer::Project { project_id, look },
            ));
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
            StartFolderAnswer::Agent { session_id, lead } => {
                let status = status_at_rest(&lead);
                if let Some(session) = self.session_by_id(&session_id) {
                    let written = session.directory().to_string();
                    self.learn_real_folder(written, lead);
                }
                self.agent_start_folder_answered(&session_id, status);
            }
            StartFolderAnswer::Project { project_id, look } => {
                let mut learned = None;
                if let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) {
                    project.path_missing = look.missing;
                    project.current_branch = look.current_branch;
                    if project.leading_branch.is_none() {
                        project.leading_branch.clone_from(&look.leading_branch);
                        learned = look.leading_branch;
                    }
                }
                self.save_project_folders();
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

impl Awaited {
    /// Whether the folder has just gone silent, answered `true` once.
    fn went_silent(&mut self) -> bool {
        let went = self.said == Said::NotYet && self.look.is_silent();
        if went {
            self.said = Said::Yes;
        }
        went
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
            SILENT_AFTER.as_secs()
        ))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::engine::test_support::{sample_project, sample_standalone_session, test_engine};
    use crate::engine::{ConversationRuntime, Engine, StatusUpdate};
    use crate::folder_wait::{GitHangs, Look, Silenced, looks_waiting_at};
    use crate::ids::TabId;
    use crate::model::SessionStatus;
    use crate::statusline::StatusTone;
    use crate::worker::WorkerEvent;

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

    /// A repository at `path` on `trunk`, with the branch `named` beside it.
    fn repo(path: &Path, named: &str) {
        std::fs::create_dir_all(path).unwrap();
        for args in [
            &["init", "--quiet", "-b", "trunk"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "x",
            ][..],
            &["branch", "--", named][..],
        ] {
            git(path, args);
        }
    }

    fn git(path: &Path, args: &[&str]) {
        let ran = std::process::Command::new("git")
            .args(args)
            .current_dir(path)
            .status()
            .unwrap();
        assert!(ran.success(), "git {args:?}");
    }

    /// The one-time message about `name`, while no surface has shown it.
    fn notice_about(engine: &Engine, name: &str) -> Option<StatusUpdate> {
        engine
            .unsaid_notices()
            .into_iter()
            .find(|notice| notice.message.contains(name))
    }

    /// Hand every answer that came to the engine until `done`, failing after
    /// ten seconds; answers the status keys taken back meanwhile.
    fn poll_until(engine: &mut Engine, what: &str, done: impl Fn(&Engine) -> bool) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut withdrawn = Vec::new();
        while !done(engine) {
            assert!(Instant::now() < deadline, "{what}");
            engine.poll_start_folders();
            while let Ok(event) = engine.worker_rx.try_recv() {
                if let WorkerEvent::PollerStatusWithdrawn(key) = &event {
                    withdrawn.push(key.clone());
                }
                let _ = engine.process_worker_event(event);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        withdrawn
    }

    /// The wait for a folder that is merely slow says nothing: only after ten
    /// seconds without an answer is the drive called silent, as a warning that
    /// promises a reopen only for an agent the start would have reopened.
    #[test]
    fn only_a_folder_silent_for_ten_seconds_is_called_silent() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let root = tmp.path().join("drive");
        let (_, keeps) = agent_on_a_silent_drive(&mut engine, "keeps", &root, Reopens::Yes);
        let (_, stays) = agent_on_a_silent_drive(&mut engine, "stays", &root, Reopens::No);
        let began = Instant::now();
        engine.normalize_restored_sessions();
        assert!(began.elapsed() < Duration::from_secs(4), "the start waited");
        engine.poll_start_folders();
        assert_eq!(
            engine.unsaid_notices().len(),
            0,
            "a cold disk is no dead drive"
        );
        assert_eq!(engine.auto_reopen_candidates(), Vec::new());

        keeps.pass_the_wait();
        stays.pass_the_wait();
        engine.poll_start_folders();
        let keeps = notice_about(&engine, "keeps-title").expect("said for the reopening agent");
        assert_eq!(keeps.tone, StatusTone::Warning, "{keeps:?}");
        assert!(keeps.message.contains("reopen by themselves"), "{keeps:?}");
        let stays = notice_about(&engine, "stays-title").expect("said for the other agent");
        assert!(!stays.message.contains("reopen"), "{stays:?}");
        assert!(stays.message.contains("network share"), "{stays:?}");
    }

    /// Once the folder answers, its message goes, though a surface has shown
    /// it already; the agent's tabs are there to reopen, and a later start of
    /// dux raises nothing.
    #[test]
    fn a_message_already_shown_goes_once_the_folder_answers() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let (_, silenced) =
            agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"), Reopens::Yes);
        engine.normalize_restored_sessions();
        silenced.pass_the_wait();
        engine.poll_start_folders();
        let shown = notice_about(&engine, "far-title").expect("said");
        let key = shown.key.expect("a key");
        engine.notice_shown(&key);
        assert!(notice_about(&engine, "far-title").is_none());

        drop(silenced);
        let withdrawn = poll_until(&mut engine, "the answer never landed", |engine| {
            !engine.start_folders_wait_for_tests() && !engine.start_folders.reopens.is_empty()
        });
        assert!(withdrawn.contains(&key), "{withdrawn:?}");
        assert_eq!(engine.take_late_reopens().len(), 1);
        engine.conversations = ConversationRuntime::restored(&engine.session_store);
        assert!(notice_about(&engine, "far-title").is_none());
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
            engine.session_by_id("far").map(|session| session.status) == Some(SessionStatus::Exited)
        });
        assert_eq!(engine.take_late_reopens(), Vec::new());
        assert!(notice_about(&engine, "far-title").is_none());
    }

    /// A folder whose look ends without an answer leaves its agent stopped,
    /// and the person is told that it does not reopen.
    #[test]
    fn a_look_that_never_answers_leaves_the_agent_stopped_and_says_so() {
        let (mut engine, tmp) = test_engine();
        engine.config.ui.auto_reopen_agents = true;
        let (_, _silenced) =
            agent_on_a_silent_drive(&mut engine, "far", &tmp.path().join("drive"), Reopens::Yes);
        engine.await_agent_folder("far", Look::never());
        engine.poll_start_folders();
        assert!(!engine.awaits_agent_start_folder("far"));
        assert_eq!(engine.take_late_reopens(), Vec::new());
        let said = notice_about(&engine, "far-title").expect("said").message;
        assert!(said.contains("does not reopen by itself"), "{said}");
    }

    /// The person deletes an agent whose folder is on the dead drive, one
    /// before dux called it silent and one after: dux stops waiting for both,
    /// says nothing of the first, and takes back what it said of the second.
    #[test]
    fn a_deleted_agent_on_a_silent_drive_is_waited_for_no_more() {
        let (mut engine, tmp) = test_engine();
        let root = tmp.path().join("drive");
        let (_, early) = agent_on_a_silent_drive(&mut engine, "early", &root, Reopens::No);
        let (_, late) = agent_on_a_silent_drive(&mut engine, "late", &root, Reopens::No);
        engine.normalize_restored_sessions();
        late.pass_the_wait();
        engine.poll_start_folders();
        let said = notice_about(&engine, "late-title").expect("said");
        engine.notice_shown(&said.key.clone().expect("a key"));

        engine
            .sessions
            .retain(|session| session.id != "early" && session.id != "late");
        early.pass_the_wait();
        engine.poll_start_folders();
        let mut withdrawn = Vec::new();
        while let Ok(event) = engine.worker_rx.try_recv() {
            if let WorkerEvent::PollerStatusWithdrawn(key) = event {
                withdrawn.push(key);
            }
        }
        assert!(!engine.awaits_agent_start_folder("early"));
        assert!(!engine.awaits_agent_start_folder("late"));
        assert!(
            withdrawn.contains(&said.key.expect("a key")),
            "{withdrawn:?}"
        );
        assert_eq!(engine.unsaid_notices().len(), 0);
    }

    /// The projects, as `[[projects]]` writes them.
    fn configs(projects: &[(&str, &Path)]) -> Vec<crate::config::ProjectConfig> {
        projects
            .iter()
            .map(|(id, path)| crate::config::ProjectConfig {
                id: (*id).to_string(),
                path: path.to_string_lossy().into_owned(),
                name: Some(format!("{id}-name")),
                default_provider: None,
                leading_branch: None,
                auto_reopen_agents: None,
                startup_command: None,
                env: std::collections::BTreeMap::new(),
            })
            .collect()
    }

    /// Load `projects` as a start does, into an engine that then looks at its
    /// agents.
    fn start_with(engine: &mut Engine, projects: &[(&str, &Path)]) {
        let projects = configs(projects);
        for project in &projects {
            engine.session_store.upsert_project(project).unwrap();
        }
        engine.projects = crate::project_browser::load_projects_at_start(
            &projects,
            &std::collections::HashMap::new(),
            &engine.config,
            &mut engine.start_folders,
        );
        engine.normalize_restored_sessions();
    }

    /// One project's folder is silent, git hangs in another's, and an agent's
    /// folder is silent too: the whole start waits about two seconds for all of
    /// them together. Only the silent ones are called silent, and what each
    /// answers later is applied, the leading branch saved.
    #[test]
    fn a_start_waits_once_for_everything_and_applies_what_comes_later() {
        let (mut engine, tmp) = test_engine();
        let root = tmp.path().join("drive");
        let (dead, hung) = (root.join("dead"), root.join("hung"));
        repo(&dead, "a");
        repo(&hung, "a");
        let (_, agent) = agent_on_a_silent_drive(&mut engine, "far", &root, Reopens::No);
        let silenced = crate::folder_wait::silence(&dead);
        let hangs = GitHangs::at(&hung);
        let began = Instant::now();
        start_with(&mut engine, &[("p-dead", &dead), ("p-hung", &hung)]);
        assert!(
            began.elapsed() < Duration::from_secs(4),
            "the start waited {:?}",
            began.elapsed()
        );
        silenced.pass_the_wait();
        agent.pass_the_wait();
        engine.poll_start_folders();
        assert!(notice_about(&engine, "p-dead-name").is_some());
        assert!(notice_about(&engine, "far-title").is_some());
        assert!(notice_about(&engine, "p-hung-name").is_none());

        drop((silenced, hangs, agent));
        poll_until(&mut engine, "a project never read its branch", |engine| {
            engine
                .projects
                .iter()
                .all(|project| project.current_branch == "trunk")
        });
        let saved = engine.session_store.load_projects().unwrap();
        assert!(
            saved
                .iter()
                .all(|project| project.leading_branch.as_deref() == Some("trunk")),
            "{saved:?}"
        );
        assert!(notice_about(&engine, "p-dead-name").is_none());
    }

    /// A project whose folder answers late that it is gone is shown missing,
    /// as the start would have shown it.
    #[test]
    fn a_late_answer_that_a_project_is_gone_shows_it_missing() {
        let (mut engine, tmp) = test_engine();
        let dead = tmp.path().join("drive").join("repo");
        std::fs::create_dir_all(&dead).unwrap();
        let silenced = crate::folder_wait::silence(&dead);
        start_with(&mut engine, &[("p-dead", &dead)]);
        assert!(!engine.projects[0].path_missing);
        std::fs::remove_dir(&dead).unwrap();
        drop(silenced);
        poll_until(&mut engine, "the project's answer never landed", |engine| {
            engine.projects[0].path_missing
        });
        assert_eq!(engine.unsaid_notices().len(), 0);
    }

    /// The person adds a project on a silent drive to the config and reloads,
    /// again and again: one look waits on the folder, not one for each reload,
    /// and once the folder answers the project reads its branch.
    #[test]
    fn a_project_a_reload_brings_in_while_silent_is_read_when_it_answers() {
        let (mut engine, tmp) = test_engine();
        let dead = tmp.path().join("drive").join("repo");
        repo(&dead, "a");
        let silenced = crate::folder_wait::silence(&dead);
        for project in configs(&[("p-dead", &dead)]) {
            engine.session_store.upsert_project(&project).unwrap();
        }
        for _ in 0..3 {
            let store =
                crate::storage::SessionStore::open_live(&engine.paths.sessions_db_path).unwrap();
            let began = Instant::now();
            let built = crate::project_browser::reload_project_list(&store, &engine.config)
                .expect("a list");
            assert!(began.elapsed() < Duration::from_secs(4), "a reload waited");
            engine.reloaded_projects = Some(crate::engine::ReloadProjects {
                at_start: engine.projects.clone(),
                built: Some(built.projects),
                silent: built.silent,
            });
            engine.projects = engine.take_reloaded_projects().expect("adopted");
        }
        assert_eq!(looks_waiting_at(&dead), 1);
        assert_eq!(engine.start_folders.projects.len(), 1);
        assert_eq!(engine.projects[0].current_branch, "");

        drop(silenced);
        poll_until(&mut engine, "the project was never read", |engine| {
            engine.projects[0].current_branch == "trunk"
        });
    }

    /// Reload the config with project `id` at `path`, as a surface adopts a
    /// reload.
    fn reload_with(engine: &mut Engine, id: &str, path: &Path) {
        for project in configs(&[(id, path)]) {
            engine.session_store.upsert_project(&project).unwrap();
        }
        let store =
            crate::storage::SessionStore::open_live(&engine.paths.sessions_db_path).unwrap();
        let built =
            crate::project_browser::reload_project_list(&store, &engine.config).expect("a list");
        engine.reloaded_projects = Some(crate::engine::ReloadProjects {
            at_start: engine.projects.clone(),
            built: Some(built.projects),
            silent: built.silent,
        });
        engine.projects = engine.take_reloaded_projects().expect("adopted");
    }

    /// The status keys taken back by what the engine has sent so far.
    fn withdrawn_keys(engine: &mut Engine) -> Vec<String> {
        let mut withdrawn = Vec::new();
        while let Ok(event) = engine.worker_rx.try_recv() {
            if let WorkerEvent::PollerStatusWithdrawn(key) = event {
                withdrawn.push(key);
            }
        }
        withdrawn
    }

    /// A reload that moves a project whose folder was said not to answer takes
    /// the message back, whether its new folder answers or not.
    #[test]
    fn a_project_a_reload_moves_off_a_silent_folder_is_no_longer_said_silent() {
        let (mut engine, tmp) = test_engine();
        let drive = tmp.path().join("drive");
        let (dead, other_dead, alive) = (drive.join("dead"), drive.join("other"), drive.join("ok"));
        for path in [&dead, &other_dead, &alive] {
            repo(path, "a");
        }
        let silenced = crate::folder_wait::silence(&dead);
        start_with(&mut engine, &[("p-dead", &dead)]);
        silenced.pass_the_wait();
        engine.poll_start_folders();
        let key = notice_about(&engine, "p-dead-name")
            .expect("said")
            .key
            .expect("a key");
        let _ = withdrawn_keys(&mut engine);

        let other_silenced = crate::folder_wait::silence(&other_dead);
        reload_with(&mut engine, "p-dead", &other_dead);
        engine.poll_start_folders();
        assert!(
            withdrawn_keys(&mut engine).contains(&key),
            "the message names a folder the project no longer has"
        );
        assert!(notice_about(&engine, "p-dead-name").is_none());

        other_silenced.pass_the_wait();
        engine.poll_start_folders();
        assert!(
            notice_about(&engine, "p-dead-name").is_some(),
            "its new folder is said"
        );
        reload_with(&mut engine, "p-dead", &alive);
        engine.poll_start_folders();
        assert!(withdrawn_keys(&mut engine).contains(&key));
        assert!(notice_about(&engine, "p-dead-name").is_none());
        assert_eq!(engine.projects[0].current_branch, "trunk");
        drop((silenced, other_silenced));
    }

    /// The first start after an upgrade reads where every recorded branch
    /// points. One agent's worktree is in dux's own folder while its project is
    /// where git hangs: the start waits for neither, the other agent's branch
    /// gets its commit, and the hanging one gets its own when git answers.
    #[test]
    fn the_branch_list_upgrade_holds_up_no_start_and_is_finished_later() {
        let (mut engine, tmp) = test_engine();
        let mut repos = Vec::new();
        for id in ["alive", "dead"] {
            let project = tmp.path().join("projects").join(id);
            repo(&project, &format!("work-{id}"));
            let worktree = tmp.path().join("worktrees").join(id);
            git(
                &project,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    &worktree.to_string_lossy(),
                    &format!("work-{id}"),
                ],
            );
            let mut session = crate::engine::test_support::sample_session(id, id, "x");
            let managed = session.workspace.as_managed_mut().unwrap();
            managed.worktree_path = worktree.to_string_lossy().into_owned();
            managed.branch_name = format!("work-{id}");
            managed.initial_branch = format!("work-{id}");
            engine.session_store.upsert_session(&session).unwrap();
            engine
                .projects
                .push(sample_project(id, &project.to_string_lossy()));
            repos.push(project);
        }
        let db = engine.paths.sessions_db_path.clone();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch("drop table session_branch_history")
            .unwrap();
        let hangs = GitHangs::at(&repos[1]);
        let began = Instant::now();
        engine.session_store = crate::storage::SessionStore::open(&db).unwrap();
        engine.sessions = engine.session_store.load_sessions().unwrap();
        engine.normalize_restored_sessions();
        assert!(began.elapsed() < Duration::from_secs(4), "the start waited");

        let tip = |engine: &Engine, id: &str| {
            engine
                .session_store
                .load_branch_history(id)
                .unwrap()
                .into_iter()
                .find(|entry| entry.name == format!("work-{id}"))
                .and_then(|entry| entry.tip)
        };
        poll_until(
            &mut engine,
            "the answering branch got no commit",
            |engine| tip(engine, "alive").is_some(),
        );
        assert_eq!(tip(&engine, "dead"), None);
        assert_eq!(engine.unsaid_notices().len(), 0);
        drop(hangs);
        poll_until(&mut engine, "the other branch got no commit", |engine| {
            tip(engine, "dead").is_some()
        });
        assert_eq!(engine.session_store.branches_without_a_tip().unwrap(), []);
    }

    /// A start's question about a claim that never ran is said in dux.log as dux not
    /// having asked, never as git answering with an error, whatever was said before.
    #[test]
    fn a_question_about_a_claim_that_never_ran_is_logged_as_never_asked() {
        let (mut engine, tmp) = test_engine();
        let path = tmp.path().join("worktrees/otter");
        engine
            .session_store
            .claim_worktree_record(&crate::storage::NewWorktreeRecord {
                project: crate::storage::RecordProject {
                    id: "p1",
                    name: None,
                    path: Some("/code/p1"),
                },
                path: path.to_str().unwrap(),
                path_in_root: None,
                branch: Some("otter"),
                branch_origin: None,
            })
            .unwrap();
        let [record] = engine
            .session_store
            .unsettled_worktree_records()
            .unwrap()
            .try_into()
            .expect("one claim");
        engine
            .start_folders
            .claims
            .push((record, Look::never(), super::Said::Yes));

        let ((), logged) = crate::logger::capture_for_test(|| engine.take_unsettled_worktrees());

        let said: Vec<_> = logged
            .iter()
            .filter(|line| line.contains(path.to_str().unwrap()))
            .collect();
        assert_eq!(said.len(), 1, "{logged:?}");
        assert!(!said[0].contains("error"), "{said:?}");
        assert!(said[0].contains("could not ask git"), "{said:?}");
    }

    /// git that answers a start's question about a claim with an error, after dux.log
    /// said it had not answered, is said in dux.log once more, and only once.
    #[test]
    fn a_git_error_after_its_silence_was_logged_is_logged_once() {
        let (mut engine, tmp) = test_engine();
        let path = tmp.path().join("worktrees/otter");
        engine
            .session_store
            .claim_worktree_record(&crate::storage::NewWorktreeRecord {
                project: crate::storage::RecordProject {
                    id: "p1",
                    name: None,
                    path: Some("/code/p1"),
                },
                path: path.to_str().unwrap(),
                path_in_root: None,
                branch: Some("otter"),
                branch_origin: None,
            })
            .unwrap();
        let [record] = engine
            .session_store
            .unsettled_worktree_records()
            .unwrap()
            .try_into()
            .expect("one claim");
        let look = super::CLAIM_LOOKS.ask(&(tmp.path().to_path_buf(), path.clone()), || None);
        assert_eq!(look.wait(), crate::folder_wait::Late::Answered(None));
        engine
            .start_folders
            .claims
            .push((record, look, super::Said::Yes));

        let ((), logged) = crate::logger::capture_for_test(|| {
            engine.take_unsettled_worktrees();
            engine.take_unsettled_worktrees();
        });

        let said: Vec<_> = logged
            .iter()
            .filter(|line| line.contains(path.to_str().unwrap()))
            .collect();
        assert_eq!(said.len(), 1, "{logged:?}");
        assert!(said[0].contains("with an error"), "{said:?}");
    }
}
