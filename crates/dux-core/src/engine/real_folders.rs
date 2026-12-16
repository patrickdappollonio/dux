//! The real folder each agent's written folder names, and the launches that
//! wait for it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::KnownCli;
use crate::folder_wait::FolderLead;
use crate::ids::TabIdRef;
use crate::model::{AgentSession, ConversationStart, ProviderKind};
use crate::storage::SessionStore;
use crate::worker::AgentLaunchRequest;

use super::conversations::Tracking;
use super::{Engine, InFlightKey, ResumeStart};

/// The prefix of the `app_state` keys that keep the real folder of a written
/// spelling, followed by the spelling.
const REAL_FOLDER_STATE_PREFIX: &str = "real_folder:";

/// The prefix of the name of the message that a folder did not answer,
/// followed by the folder as written.
const FOLDER_UNANSWERED_NOTICE_PREFIX: &str = "folder_unanswered:";

/// How long a start waits for dux to learn where a folder leads before it goes
/// ahead with what dux knows. Shorter than [`crate::folder_wait::SILENT_AFTER`],
/// so a start goes on before dux calls any drive silent.
pub(super) const FOLDER_LOOK_WAIT: Duration = Duration::from_secs(5);

/// Why dux stopped waiting for a look at a folder.
#[derive(Clone, Copy, Debug)]
enum GaveUp {
    /// The look did not answer within [`FOLDER_LOOK_WAIT`].
    TimeRanOut,
    CouldNotLook,
}

/// Where the folders of agents and projects lead, as the database keeps it for the next run;
/// which spellings a look of this run answered; and the starts' waits for the rest.
#[derive(Debug, Default)]
pub struct RealFolders {
    /// The real folder of each written spelling that names one, as saved.
    known: HashMap<String, PathBuf>,
    /// The spellings a look of this run answered, whether or not they name a
    /// folder.
    looked: HashSet<String>,
    /// When a waiting start first asked about each spelling not answered yet.
    asked: HashMap<String, Instant>,
    /// The spellings whose look did not answer in time or could not start: no
    /// start waits for them again until a look answers.
    unanswered: HashSet<String>,
    /// The spellings of `unanswered` the person has been told about.
    told: HashSet<String>,
}

/// Where earlier runs learned each folder leads, by the folder as written.
fn earlier_answers(store: &SessionStore) -> HashMap<String, PathBuf> {
    let stored = match store.app_states_with_prefix(REAL_FOLDER_STATE_PREFIX) {
        Ok(stored) => stored,
        Err(err) => {
            crate::logger::error(&format!(
                "could not read the real folders of agents' folders: {err:#}"
            ));
            return HashMap::new();
        }
    };
    stored
        .into_iter()
        .map(|(key, real)| {
            (
                key[REAL_FOLDER_STATE_PREFIX.len()..].to_string(),
                PathBuf::from(real),
            )
        })
        .collect()
}

fn teach_folder_wait(known: &HashMap<String, PathBuf>) {
    for (written, real) in known {
        crate::folder_wait::remember(Path::new(written), real.clone());
    }
}

impl RealFolders {
    /// What a new run starts with: the answers of earlier runs, none of them
    /// looked at again yet.
    pub fn restored(store: &SessionStore) -> Self {
        let known = earlier_answers(store);
        teach_folder_wait(&known);
        Self {
            known,
            ..Self::default()
        }
    }

    /// Teach [`crate::folder_wait`] where earlier runs learned each folder
    /// leads, for a folder that does not answer now, without a run's state.
    pub fn recall_earlier_answers(store: &SessionStore) {
        teach_folder_wait(&earlier_answers(store));
    }

    /// Whether a start that reads `written` waits for a look at it: no look of
    /// this run has answered for it, and none has been given up on.
    fn awaits(&self, written: &str) -> bool {
        !self.looked.contains(written) && !self.unanswered.contains(written)
    }

    /// Start every wait for a look as if it had begun `by` earlier.
    #[cfg(test)]
    pub(super) fn age_waits_for_tests(&mut self, by: Duration) {
        for asked in self.asked.values_mut() {
            *asked = asked.checked_sub(by).expect("an earlier instant");
        }
    }

    /// Keep a look's answer for `written`: the folder it names, or that it
    /// names none, which drops an earlier answer. A folder that could not be
    /// read keeps the earlier answer.
    fn learn(&mut self, store: &SessionStore, written: String, lead: FolderLead) {
        let real = match lead {
            FolderLead::Real(real) => Some(real),
            FolderLead::NoSuchFolder => None,
            FolderLead::Unreadable(why) => {
                crate::logger::warn(&format!(
                    "could not read where the folder {written} leads, so dux keeps what it \
                     knew of it: {why}"
                ));
                self.answered(written);
                return;
            }
        };
        let key = format!("{REAL_FOLDER_STATE_PREFIX}{written}");
        let saved = match real.as_ref().and_then(|real| real.to_str()) {
            Some(real)
                if self
                    .known
                    .get(&written)
                    .is_none_or(|known| known != Path::new(real)) =>
            {
                store.set_app_state(&key, real)
            }
            None if self.known.contains_key(&written) => store.remove_app_state(&key),
            Some(_) | None => Ok(()),
        };
        if let Err(err) = saved {
            crate::logger::error(&format!(
                "could not save the real folder of {written}: {err:#}"
            ));
        }
        match real {
            Some(real) => self.known.insert(written.clone(), real),
            None => self.known.remove(&written),
        };
        self.answered(written);
    }

    fn answered(&mut self, written: String) {
        self.asked.remove(&written);
        self.unanswered.remove(&written);
        self.told.remove(&written);
        self.looked.insert(written);
    }

    /// Drop what is saved about `written`, which no agent or project names any more.
    fn forget(&mut self, store: &SessionStore, written: &str) {
        self.looked.remove(written);
        self.asked.remove(written);
        self.unanswered.remove(written);
        self.told.remove(written);
        if self.known.remove(written).is_some()
            && let Err(err) =
                store.remove_app_state(&format!("{REAL_FOLDER_STATE_PREFIX}{written}"))
        {
            crate::logger::error(&format!(
                "could not drop the real folder of {written}: {err:#}"
            ));
        }
    }
}

/// Whether two folders, as the records of their agents write them, are one, compared by where
/// dux last learned each leads. Reads nothing from disk.
pub(crate) fn same_known_folder(a: &str, b: &str) -> bool {
    crate::worktree_ops::spelled_same(&known_folder(a), &known_folder(b))
}

/// Whether the agent folder written `inner` is the folder written `outer`
/// or inside it, compared as [`same_known_folder`] compares.
pub(crate) fn known_folder_holds(outer: &str, inner: &str) -> bool {
    crate::worktree_ops::spelled_under(&known_folder(inner), &known_folder(outer))
}

fn known_folder(written: &str) -> PathBuf {
    crate::folder_wait::known_real(Path::new(written))
}

impl Engine {
    /// Save what a look found for `written`, when an agent or a project names
    /// it, and take back the message that it did not answer.
    pub(crate) fn learn_real_folder(&mut self, written: String, lead: FolderLead) {
        if self.real_folders.unanswered.contains(&written) {
            self.withdraw_notice(&format!("{FOLDER_UNANSWERED_NOTICE_PREFIX}{written}"));
        }
        if !self.is_a_known_folder(&written) {
            self.real_folders.forget(&self.session_store, &written);
            return;
        }
        self.real_folders.learn(&self.session_store, written, lead);
    }

    /// Whether an agent or a project has its folder written `written`.
    fn is_a_known_folder(&self, written: &str) -> bool {
        self.sessions
            .iter()
            .any(|session| session.directory() == written)
            || self.projects.iter().any(|project| project.path == written)
    }

    /// Drop what earlier runs kept about folders that no agent or project has
    /// any more.
    pub(crate) fn forget_folders_of_no_agent(&mut self) {
        let unowned: Vec<String> = self
            .real_folders
            .known
            .keys()
            .filter(|written| !self.is_a_known_folder(written))
            .cloned()
            .collect();
        for written in unowned {
            self.real_folders.forget(&self.session_store, &written);
        }
    }

    /// Drop what is saved about the folder of `session`, an agent being deleted, unless another
    /// agent or a project writes it the same way.
    pub(crate) fn forget_real_folder_of(&mut self, session: &AgentSession) {
        let written = session.directory();
        if self
            .sessions
            .iter()
            .any(|other| other.id != session.id && other.directory() == written)
            || self.projects.iter().any(|project| project.path == written)
        {
            return;
        }
        self.real_folders.forget(&self.session_store, written);
    }

    /// The agents whose folders the start of `tab_id` waits for: those among `session` and the
    /// agents whose runs its decision reads whose folder no look of this run has answered or
    /// given up on. Empty when the decision reads no folder or the CLI is not learned yet.
    pub(super) fn folders_a_start_waits_for(
        &self,
        session: &AgentSession,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) -> Vec<String> {
        if !session.workspace.takes_other_agents() {
            return Vec::new();
        }
        let resolved = crate::config::resolve_provider(&self.config, provider);
        let readers = match self.provider_tracking(&resolved.config) {
            Tracking::Pending => return Vec::new(),
            Tracking::Tracked(cli) => {
                if !self.may_continue_once(tab_id, &resolved.provider, cli, requested, resume_start)
                {
                    return Vec::new();
                }
                self.agents_with_a_conversation_of(session, cli)
            }
            Tracking::Untracked => {
                let continues = (requested.is_resume() || resume_start == ResumeStart::Required)
                    && resolved.config.supports_session_resume()
                    && (resume_start == ResumeStart::Required
                        || session.has_started_provider(&resolved.provider));
                if !continues {
                    return Vec::new();
                }
                self.sessions
                    .iter()
                    .filter(|other| {
                        other.id != session.id
                            && other.started_providers.iter().any(|ran| {
                                self.providers_share_continue(
                                    &ProviderKind::new(ran.clone()),
                                    &resolved.provider,
                                )
                            })
                    })
                    .collect()
            }
        };
        // A managed agent's folder is compared as dux last learned it: its own
        // looks refresh that, and a start never waits for one.
        let readers: Vec<&AgentSession> = readers
            .into_iter()
            .filter(|agent| agent.workspace.takes_other_agents())
            .collect();
        if readers.is_empty() {
            return Vec::new();
        }
        std::iter::once(session)
            .chain(readers)
            .filter(|agent| self.real_folders.awaits(agent.directory()))
            .map(|agent| agent.id.clone())
            .collect()
    }

    /// [`Self::folders_a_start_waits_for`] for a launch whose decision waits.
    pub(super) fn folders_awaited_by(&self, request: &AgentLaunchRequest) -> Vec<String> {
        let Some((requested, resume_start)) = request.plan.awaiting else {
            return Vec::new();
        };
        self.folders_a_start_waits_for(
            &request.session,
            &request.tab_id,
            &request.provider,
            requested,
            resume_start,
        )
    }

    /// Whether a tracked start of `tab_id` may continue the folder's last
    /// conversation once, the one tracked decision that reads other folders.
    fn may_continue_once(
        &self,
        tab_id: &TabIdRef,
        provider: &ProviderKind,
        cli: KnownCli,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) -> bool {
        if resume_start == ResumeStart::Required {
            return cli.continues_from_before();
        }
        requested.is_resume()
            && self
                .session_store
                .tab_conversation(tab_id.as_str(), provider.as_str())
                .ok()
                .flatten()
                .is_some_and(|row| row.cli == cli.as_str() && row.continue_once)
    }

    /// The agents other than `session` with a tab that has a recorded or
    /// running conversation of `cli`, which continuing once may pick.
    fn agents_with_a_conversation_of(
        &self,
        session: &AgentSession,
        cli: KnownCli,
    ) -> Vec<&AgentSession> {
        let recorded = match self.session_store.tab_conversations() {
            Ok(recorded) => Some(recorded),
            Err(err) => {
                // Any other agent may have one, so the start waits for every
                // folder; its decision then reads the database again.
                crate::logger::error(&format!(
                    "could not read the tabs' conversations, so a start waits for every agent's folder: {err:#}"
                ));
                None
            }
        };
        self.sessions
            .iter()
            .filter(|other| {
                other.id != session.id
                    && self.tab_ids_for_session(&other.id).iter().any(|id| {
                        let Some(recorded) = &recorded else {
                            return true;
                        };
                        self.tab_launch_runs(id, cli)
                            || recorded.iter().any(|row| {
                                row.tab_id == id.as_str()
                                    && row.cli == cli.as_str()
                                    && (row.conversation_id.is_some() || row.continue_once)
                            })
                    })
            })
            .collect()
    }

    /// Ask the folder probe about the folders of agents `ids` and start the wait for each not
    /// asked about yet; a look that cannot start is given up on at once.
    pub(super) fn look_at_folders_of(&mut self, ids: &[String]) {
        let now = Instant::now();
        let mut not_started = Vec::new();
        for id in ids {
            let Some(written) = self
                .session_by_id(id)
                .map(|session| session.directory().to_string())
            else {
                continue;
            };
            self.real_folders
                .asked
                .entry(written.clone())
                .or_insert(now);
            self.spawn_folder_repo_probe(id);
            if !self.is_in_flight(&InFlightKey::FolderRepoProbe(id.clone())) {
                not_started.push(written);
            }
        }
        self.give_up_on_folders(not_started, GaveUp::CouldNotLook);
    }

    /// Give up on the folders a waiting start has waited for past the look wait,
    /// so it goes ahead; the tick supplies the clock.
    pub fn poll_folder_look_waits(&mut self) {
        self.say_silent_unanswered_folders();
        if self.real_folders.asked.is_empty() {
            return;
        }
        let waited: HashSet<String> = self
            .parked_launches()
            .iter()
            .flat_map(|request| self.folders_awaited_by(request))
            .filter_map(|id| {
                self.session_by_id(&id)
                    .map(|session| session.directory().to_string())
            })
            .collect();
        // A wait no start is in any more ends, so a later start waits afresh.
        self.real_folders
            .asked
            .retain(|written, _| waited.contains(written));
        let overdue: Vec<String> = self
            .real_folders
            .asked
            .iter()
            .filter(|(_, asked)| asked.elapsed() >= FOLDER_LOOK_WAIT)
            .map(|(written, _)| written.clone())
            .collect();
        self.give_up_on_folders(overdue, GaveUp::TimeRanOut);
    }

    /// Stop waiting for the looks at `folders` and let the starts that waited go ahead with what
    /// dux knows. A look that could not start is said at once; one that ran out of time is said
    /// only once its folder has gone silent, by [`Self::say_silent_unanswered_folders`].
    fn give_up_on_folders(&mut self, folders: Vec<String>, why: GaveUp) {
        if folders.is_empty() {
            return;
        }
        for written in folders {
            self.real_folders.asked.remove(&written);
            if !self.real_folders.unanswered.insert(written.clone()) {
                continue;
            }
            match why {
                GaveUp::TimeRanOut => crate::logger::warn(&format!(
                    "folder {written} did not say where it leads in time, so the starts \
                     waiting for it go ahead"
                )),
                GaveUp::CouldNotLook => {
                    crate::logger::warn(&format!(
                        "dux could not start the look at folder {written}, so the starts \
                         waiting for it go ahead"
                    ));
                    let opening = crate::prose::Prose::new()
                        .text("dux could not start looking where the folder ")
                        .name(written.clone())
                        .text(" leads");
                    self.say_folder_went_unanswered(written, opening);
                }
            }
        }
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::WaitingStartsDue);
    }

    /// Say which folders a start went ahead without have gone silent, once each,
    /// unless the start's own message about an agent in that folder says so.
    fn say_silent_unanswered_folders(&mut self) {
        let due: Vec<String> = self
            .real_folders
            .unanswered
            .iter()
            .filter(|written| !self.real_folders.told.contains(*written))
            .filter(|written| {
                crate::folder_wait::silent_folder_holding(Path::new(written)).is_some()
            })
            .filter(|written| {
                !self.sessions.iter().any(|session| {
                    session.directory() == written.as_str()
                        && self.awaits_agent_start_folder(&session.id)
                })
            })
            .cloned()
            .collect();
        for written in due {
            let opening = crate::prose::Prose::new()
                .text("The folder ")
                .name(written.clone())
                .text(format!(
                    " did not answer within {} seconds",
                    crate::folder_wait::SILENT_AFTER.as_secs()
                ));
            self.say_folder_went_unanswered(written, opening);
        }
    }

    fn say_folder_went_unanswered(&mut self, written: String, opening: crate::prose::Prose) {
        let sentence = opening.text(
            ", so the start that waited for it went ahead with what dux knew of it. Check \
             that the drive or network share it is on is connected; if another agent reaches \
             it through a link, check which conversation each agent continued.",
        );
        self.warn_this_run(
            &format!("{FOLDER_UNANSWERED_NOTICE_PREFIX}{written}"),
            sentence,
        );
        self.real_folders.told.insert(written);
    }
}
