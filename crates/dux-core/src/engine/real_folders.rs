//! The real folder each agent's written folder names, and the launches that
//! wait for it.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::model::{AgentSession, ConversationStart};
use crate::storage::SessionStore;

use super::{Engine, ResumeStart};

/// The prefix of the `app_state` keys that keep the real folder of a written
/// spelling, followed by the spelling.
const REAL_FOLDER_STATE_PREFIX: &str = "real_folder:";

/// The real folders agents' written folders name, as the folder probe last
/// resolved them, kept in the database so a start of dux knows them before any
/// probe of its own answers; and which spellings a probe of this run answered.
#[derive(Debug, Default)]
pub struct RealFolders {
    /// The real folder of each written spelling that names one.
    known: HashMap<String, PathBuf>,
    /// The spellings a probe of this run answered, whether or not they name a
    /// folder.
    looked: HashSet<String>,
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
            looked: HashSet::new(),
        }
    }

    /// The real folder `written` names, as last resolved, else `written`.
    fn real<'a>(&'a self, written: &'a str) -> &'a Path {
        self.known
            .get(written)
            .map_or_else(|| Path::new(written), PathBuf::as_path)
    }

    /// Whether a probe of this run answered for `written`.
    fn looked_at(&self, written: &str) -> bool {
        self.looked.contains(written)
    }

    /// Keep a probe's answer for `written`: the folder it names, or `None`
    /// when it names none, which drops an earlier answer.
    fn learn(&mut self, store: &SessionStore, written: String, real: Option<PathBuf>) {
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
        self.looked.insert(written);
    }

    /// Drop what is kept about `written`, which no agent's folder is any more.
    fn forget(&mut self, store: &SessionStore, written: &str) {
        self.looked.remove(written);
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
    /// `written`: the real folder it names, or `None` when it names none.
    pub(crate) fn learn_real_folder(&mut self, written: String, real: Option<PathBuf>) {
        self.real_folders.learn(&self.session_store, written, real);
    }

    /// Drop what is kept about the folder of `session`, an agent being
    /// deleted, unless another agent's record writes it the same way.
    pub(crate) fn forget_real_folder_of(&mut self, session: &AgentSession) {
        let written = session.directory();
        if self
            .sessions
            .iter()
            .any(|other| other.id != session.id && other.directory() == written)
        {
            return;
        }
        self.real_folders.forget(&self.session_store, written);
    }

    /// Whether how `session` starts, asked to start as `requested`, waits for
    /// the folder probe: it may continue the conversation its folder keeps,
    /// there is a standalone agent that may share the folder, and the folder
    /// of one of them has not been looked at in this run, so a link could
    /// still make them one folder.
    pub(super) fn waits_for_folder_answers(
        &self,
        session: &AgentSession,
        requested: ConversationStart,
        resume_start: ResumeStart,
    ) -> bool {
        if !requested.is_resume() && resume_start == ResumeStart::Eligible {
            return false;
        }
        let mut neighbours = self
            .sessions
            .iter()
            .filter(|other| other.id != session.id && other.workspace.takes_other_agents())
            .peekable();
        neighbours.peek().is_some()
            && (!self.real_folders.looked_at(session.directory())
                || neighbours.any(|other| !self.real_folders.looked_at(other.directory())))
    }

    /// Ask the folder probe about every agent's folder no probe of this run
    /// has answered for; one already asking is left to answer.
    pub(super) fn look_at_unanswered_folders(&mut self) {
        let unanswered: Vec<String> = self
            .sessions
            .iter()
            .filter(|session| !self.real_folders.looked_at(session.directory()))
            .map(|session| session.id.clone())
            .collect();
        for id in unanswered {
            self.spawn_folder_repo_probe(&id);
        }
    }
}
