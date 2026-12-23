//! When the looks behind each agent's folder verdict began. Several looks
//! report on one folder (the engine's probe, git's check before a command, the
//! pollers, the browser's own looks), each on a thread of its own, so their
//! answers can arrive in any order: a verdict from a look that began before the
//! one behind the verdict held is dropped, and only the probe's own answer,
//! known by its token, ends the probe.

use std::collections::HashMap;
use std::time::Instant;

/// The looks at each agent's folder, by session id.
#[derive(Debug, Default)]
pub struct FolderLooks {
    looks: HashMap<String, FolderLook>,
    /// The token the last probe was given.
    last_probe: u64,
}

#[derive(Debug, Default)]
struct FolderLook {
    /// When the look behind the verdict held began.
    held: Option<Instant>,
    /// The token of the engine's probe under way.
    probing: Option<ProbeToken>,
    /// Whether a probe was asked for after the one under way began.
    asked_again: bool,
}

/// What marks one run of the engine's probe, carried by its answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProbeToken(u64);

/// What the probe's own answer means for the probing of its agent's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProbeAnswered {
    /// It is the answer of the probe under way, which ends the probe.
    pub(crate) ends_probe: bool,
    /// The probe was asked for again after it began, so another is owed.
    pub(crate) probe_again: bool,
}

impl FolderLooks {
    /// Note that the engine's probe of `session_id`'s folder begins now, and
    /// return the token its answer carries.
    pub(crate) fn begin_probe(&mut self, session_id: &str) -> ProbeToken {
        self.last_probe += 1;
        let token = ProbeToken(self.last_probe);
        let look = self.looks.entry(session_id.to_string()).or_default();
        look.probing = Some(token);
        look.asked_again = false;
        token
    }

    /// Note that a probe of `session_id`'s folder was asked for while one runs.
    pub(crate) fn ask_again(&mut self, session_id: &str) {
        self.looks
            .entry(session_id.to_string())
            .or_default()
            .asked_again = true;
    }

    /// Take in the answer of the probe `token` of `session_id`'s folder.
    pub(crate) fn probe_answered(&mut self, session_id: &str, token: ProbeToken) -> ProbeAnswered {
        let Some(look) = self.looks.get_mut(session_id) else {
            return ProbeAnswered {
                ends_probe: false,
                probe_again: false,
            };
        };
        let ends_probe = look.probing == Some(token);
        if ends_probe {
            look.probing = None;
        }
        ProbeAnswered {
            ends_probe,
            probe_again: ends_probe && std::mem::take(&mut look.asked_again),
        }
    }

    /// Whether a verdict on `session_id`'s folder from a look that began at
    /// `looked` began no earlier than the one behind the verdict held.
    pub(crate) fn is_newest(&self, session_id: &str, looked: Instant) -> bool {
        self.looks
            .get(session_id)
            .and_then(|look| look.held)
            .is_none_or(|held| held <= looked)
    }

    /// Hold the verdict on `session_id`'s folder from a look that began at
    /// `looked` when [`Self::is_newest`] says so, answering whether it did.
    pub(crate) fn hold(&mut self, session_id: &str, looked: Instant) -> bool {
        if !self.is_newest(session_id, looked) {
            return false;
        }
        self.looks.entry(session_id.to_string()).or_default().held = Some(looked);
        true
    }

    /// Forget `session_id`'s folder, whose agent is gone.
    pub(crate) fn forget(&mut self, session_id: &str) {
        self.looks.remove(session_id);
    }

    /// Whether anything is kept about `session_id`'s folder.
    #[cfg(test)]
    pub(crate) fn knows(&self, session_id: &str) -> bool {
        self.looks.contains_key(session_id)
    }
}
