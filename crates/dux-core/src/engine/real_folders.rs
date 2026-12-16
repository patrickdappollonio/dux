//! The real folder each agent's written folder names, and the launches that
//! wait for it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::conversation::KnownCli;
use crate::ids::TabIdRef;
use crate::model::{AgentSession, ConversationStart, ProviderKind};
use crate::storage::SessionStore;
use crate::worker::{AgentLaunchKind, AgentLaunchRequest};

use super::conversations::Tracking;
use super::{Engine, InFlightKey, ResumeStart};

/// The prefix of the `app_state` keys that keep the real folder of a written
/// spelling, followed by the spelling.
const REAL_FOLDER_STATE_PREFIX: &str = "real_folder:";

/// The prefix of the name of the message that a folder did not answer,
/// followed by the folder as written.
const FOLDER_UNANSWERED_NOTICE_PREFIX: &str = "folder_unanswered:";

/// How long a start waits for dux to learn where a folder leads before it goes
/// ahead with what dux knows.
pub(super) const FOLDER_LOOK_WAIT: Duration = Duration::from_secs(5);

/// What a look found about where an agent's folder, as its record writes
/// it, leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderLead {
    /// The real folder it names.
    Real(PathBuf),
    /// Nothing is there.
    NoSuchFolder,
    /// The look could not read it, for the reason given.
    Unreadable(String),
}

impl FolderLead {
    /// Where `folder` leads, read from disk.
    pub fn of(folder: &Path) -> Self {
        match folder.canonicalize() {
            Ok(real) => Self::Real(real),
            Err(err) => match err.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                    Self::NoSuchFolder
                }
                _ => Self::Unreadable(err.to_string()),
            },
        }
    }
}

/// Why dux stopped waiting for a look at a folder.
#[derive(Clone, Copy, Debug)]
enum GaveUp {
    /// The look did not answer within [`FOLDER_LOOK_WAIT`].
    TimeRanOut,
    /// The look could not be started.
    CouldNotLook,
}

/// The real folders agents' written folders name, as the folder probe last
/// resolved them, kept in the database so a start of dux knows them before any
/// probe of its own answers; which spellings a probe of this run answered; and
/// the waits of starts for the others.
#[derive(Debug, Default)]
pub struct RealFolders {
    /// The real folder of each written spelling that names one.
    known: HashMap<String, PathBuf>,
    /// The spellings a probe of this run answered, whether or not they name a
    /// folder.
    looked: HashSet<String>,
    /// When a waiting start first asked about each spelling not answered yet.
    asked: HashMap<String, Instant>,
    /// The spellings whose look did not answer in time or could not start: no
    /// start waits for them again until a look answers.
    unanswered: HashSet<String>,
}

impl RealFolders {
    /// What a new run starts with: the answers of earlier runs, none of them
    /// looked at again yet.
    pub fn restored(store: &SessionStore) -> Self {
        let stored = match store.app_states_with_prefix(REAL_FOLDER_STATE_PREFIX) {
            Ok(stored) => stored,
            Err(err) => {
                crate::logger::error(&format!(
                    "could not read the real folders of agents' folders: {err:#}"
                ));
                return Self::default();
            }
        };
        let known = stored
            .into_iter()
            .map(|(key, real)| {
                (
                    key[REAL_FOLDER_STATE_PREFIX.len()..].to_string(),
                    PathBuf::from(real),
                )
            })
            .collect();
        Self {
            known,
            ..Self::default()
        }
    }

    /// The real folder `written` names, as last resolved, else `written`.
    fn real<'a>(&'a self, written: &'a str) -> &'a Path {
        self.known
            .get(written)
            .map_or_else(|| Path::new(written), PathBuf::as_path)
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

    /// Keep a probe's answer for `written`: the folder it names, or that it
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

    /// Note that a look of this run answered for `written`.
    fn answered(&mut self, written: String) {
        self.asked.remove(&written);
        self.unanswered.remove(&written);
        self.looked.insert(written);
    }

    /// Drop what is kept about `written`, which no agent's folder is any more.
    fn forget(&mut self, store: &SessionStore, written: &str) {
        self.looked.remove(written);
        self.asked.remove(written);
        self.unanswered.remove(written);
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

impl Engine {
    /// Whether two agents' folders, as their records write them, are one
    /// folder: compared by the real folder the folder probe resolved for each,
    /// else as written. Reads nothing from disk.
    pub(crate) fn same_agent_folder(&self, a: &str, b: &str) -> bool {
        self.real_folders.real(a) == self.real_folders.real(b)
    }

    /// Whether the agent folder written `inner` is the folder written `outer`
    /// or inside it, compared as [`Self::same_agent_folder`] compares.
    pub(crate) fn agent_folder_holds(&self, outer: &str, inner: &str) -> bool {
        self.real_folders
            .real(inner)
            .starts_with(self.real_folders.real(outer))
    }

    /// Keep what the folder probe found for the agent folder written
    /// `written`, when it is a folder several agents can share.
    pub(crate) fn learn_real_folder(&mut self, written: String, lead: FolderLead) {
        if !self.folder_agents_can_share(&written) {
            self.real_folders.forget(&self.session_store, &written);
            return;
        }
        self.real_folders.learn(&self.session_store, written, lead);
    }

    /// Whether an agent that takes other agents beside it has its folder
    /// written `written`.
    fn folder_agents_can_share(&self, written: &str) -> bool {
        self.sessions
            .iter()
            .any(|session| session.workspace.takes_other_agents() && session.directory() == written)
    }

    /// Drop what earlier runs kept about folders that no agent which takes
    /// others beside it has any more.
    pub(crate) fn forget_folders_of_no_agent(&mut self) {
        let unowned: Vec<String> = self
            .real_folders
            .known
            .keys()
            .filter(|written| !self.folder_agents_can_share(written))
            .cloned()
            .collect();
        for written in unowned {
            self.real_folders.forget(&self.session_store, &written);
        }
    }

    /// Drop what is kept about the folder of `session`, an agent being
    /// deleted, unless another agent that takes others beside it writes it
    /// the same way.
    pub(crate) fn forget_real_folder_of(&mut self, session: &AgentSession) {
        let written = session.directory();
        if self.sessions.iter().any(|other| {
            other.id != session.id
                && other.workspace.takes_other_agents()
                && other.directory() == written
        }) {
            return;
        }
        self.real_folders.forget(&self.session_store, written);
    }

    /// The agents whose folders the start of `tab_id` of `session` running
    /// `provider`, asked to start as `requested`, waits for: of `session` and
    /// the agents whose earlier runs its decision reads, those whose folder no
    /// look of this run has answered and none has given up on. Empty for a
    /// start whose decision reads no folder, and while dux has not learned
    /// which CLI the provider runs, which is asked again once it has.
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
        let recorded = self.session_store.tab_conversations().unwrap_or_default();
        self.sessions
            .iter()
            .filter(|other| {
                other.id != session.id
                    && self.tab_ids_for_session(&other.id).iter().any(|id| {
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

    /// Ask the folder probe about the folders of the agents `ids`, and start
    /// the wait for each folder not asked about yet; a look that cannot start
    /// is given up on at once.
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

    /// Give up on the folders a waiting start has waited for past
    /// [`FOLDER_LOOK_WAIT`], so it goes ahead; the tick supplies the clock.
    pub fn poll_folder_look_waits(&mut self) {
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

    /// Stop waiting for the looks at `folders`: say once for each which folder
    /// did not answer and why, and let the starts that waited for them go
    /// ahead with what dux knows.
    fn give_up_on_folders(&mut self, folders: Vec<String>, why: GaveUp) {
        if folders.is_empty() {
            return;
        }
        for written in folders {
            self.real_folders.asked.remove(&written);
            if !self.real_folders.unanswered.insert(written.clone()) {
                continue;
            }
            let opening = match why {
                GaveUp::TimeRanOut => {
                    crate::logger::warn(&format!(
                        "folder {written} did not say where it leads in time, so the starts \
                         waiting for it go ahead"
                    ));
                    crate::prose::Prose::new()
                        .text(format!(
                            "dux waited {} seconds and still could not learn where the folder ",
                            FOLDER_LOOK_WAIT.as_secs()
                        ))
                        .name(written.clone())
                        .text(" leads")
                }
                GaveUp::CouldNotLook => {
                    crate::logger::warn(&format!(
                        "dux could not start the look at folder {written}, so the starts \
                         waiting for it go ahead"
                    ));
                    crate::prose::Prose::new()
                        .text("dux could not start looking where the folder ")
                        .name(written.clone())
                        .text(" leads")
                }
            };
            let sentence = opening.text(
                ", so the start that waited for it went ahead with what dux knew of it. \
                 Check that the folder can be reached; if another agent reaches it through a \
                 link, check which conversation each agent continued.",
            );
            self.say_once(
                &format!("{FOLDER_UNANSWERED_NOTICE_PREFIX}{written}"),
                super::conversations::SaidMark::Elsewhere,
                sentence,
            );
        }
        let _ = self
            .worker_tx
            .send(crate::worker::WorkerEvent::WaitingStartsDue);
    }

    /// Word `request` again by the start it now makes, after it waited and
    /// its decision was made again: a standalone agent's start that may
    /// continue a conversation, whose sentence was worded before it waited.
    pub(super) fn word_waited_start(
        &self,
        request: &mut AgentLaunchRequest,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) {
        if !request.session.workspace.takes_other_agents()
            || !(requested.is_resume() || resume_start == ResumeStart::Required)
        {
            return;
        }
        let note = self.shared_folder_fresh_note(
            &request.session,
            &request.tab_id,
            &request.provider,
            requested,
            resume_start,
        );
        let start = &request.plan.start;
        let mut sentence = match &request.kind {
            AgentLaunchKind::Reconnect { .. } => self.agent_reconnect_status_message_for(
                &request.session,
                &request.provider,
                start.conversation_start(),
            ),
            AgentLaunchKind::Tab { .. } => {
                super::resume_fallback::tab_start_sentence(request.provider.as_str(), start).into()
            }
            AgentLaunchKind::Create { .. }
            | AgentLaunchKind::ForceReconnect { .. }
            | AgentLaunchKind::ResumeFallback { .. }
            | AgentLaunchKind::StartupAutoReopen => return,
        };
        if let Some(note) = note {
            sentence.push(note);
        }
        request.status_quiet = if start.is_resume() {
            crate::statusline::QuietSurfaces::BOTH
        } else {
            crate::statusline::QuietSurfaces::LOUD
        };
        match &mut request.kind {
            AgentLaunchKind::Reconnect { status_message }
            | AgentLaunchKind::Tab { status_message, .. } => *status_message = sentence,
            AgentLaunchKind::Create { .. }
            | AgentLaunchKind::ForceReconnect { .. }
            | AgentLaunchKind::ResumeFallback { .. }
            | AgentLaunchKind::StartupAutoReopen => {}
        }
    }
}
