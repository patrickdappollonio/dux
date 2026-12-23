//! When the looks behind each agent's folder verdict began. Several looks
//! report on one folder (the engine's probe, git's check before a command, the
//! pollers), each on a thread of its own, so their answers can arrive in any
//! order: a verdict from a look that began before the one behind the verdict
//! held is dropped, and only the probe's own answer ends the probe.

use std::collections::HashMap;
use std::time::Instant;

/// The looks at each agent's folder, by session id.
#[derive(Debug, Default)]
pub struct FolderLooks(HashMap<String, FolderLook>);

#[derive(Debug, Default)]
struct FolderLook {
    /// When the look behind the verdict held began.
    held: Option<Instant>,
    /// When the engine's probe under way began.
    probing: Option<Instant>,
    /// Whether a probe was asked for after the one under way began.
    asked_again: bool,
}

/// What a verdict that arrived means for its agent's folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Heard {
    /// It is the probe's own answer, which ends the probe.
    pub(crate) ends_probe: bool,
    /// The probe was asked for again after it began, so another is owed.
    pub(crate) probe_again: bool,
    /// Its look began no earlier than the one behind the verdict held, so it
    /// is the verdict now.
    pub(crate) newest: bool,
}

impl FolderLooks {
    /// Note that the engine's probe of `session_id`'s folder begins now, and
    /// return the instant its answer carries.
    pub(crate) fn begin_probe(&mut self, session_id: &str) -> Instant {
        let now = Instant::now();
        let look = self.0.entry(session_id.to_string()).or_default();
        look.probing = Some(now);
        look.asked_again = false;
        now
    }

    /// Note that a probe of `session_id`'s folder was asked for while one runs.
    pub(crate) fn ask_again(&mut self, session_id: &str) {
        self.0
            .entry(session_id.to_string())
            .or_default()
            .asked_again = true;
    }

    /// Take in a verdict on `session_id`'s folder from a look that began at `looked`.
    pub(crate) fn heard(&mut self, session_id: &str, looked: Instant) -> Heard {
        let look = self.0.entry(session_id.to_string()).or_default();
        let ends_probe = look.probing == Some(looked);
        if ends_probe {
            look.probing = None;
        }
        let probe_again = ends_probe && std::mem::take(&mut look.asked_again);
        let newest = look.held.is_none_or(|held| held <= looked);
        if newest {
            look.held = Some(looked);
        }
        Heard {
            ends_probe,
            probe_again,
            newest,
        }
    }

    /// Forget `session_id`'s folder, whose agent is gone.
    pub(crate) fn forget(&mut self, session_id: &str) {
        self.0.remove(session_id);
    }
}
