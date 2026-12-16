//! Arm/disarm state for pull-request background work, and the single-instance
//! guard for its long-lived poller.
//!
//! Arming, disarming, and the poller's own "should I keep going" check all
//! happen under one lock, and arming spawns only when no loop is live. A plain
//! flag cannot do this: the poller reads it once per
//! [`PR_SYNC_SLICE_SECS`](super::PR_SYNC_SLICE_SECS), so a disable and enable
//! inside that window leaves two pollers running `gh` forever.
//!
//! Deciding to stop and releasing the slot are the same critical section, which
//! closes the opposite race: an enable arriving while a poller is on its way out
//! either sees the slot still taken (and the poller then sees the re-enable and
//! keeps running) or sees it free and spawns a replacement, never zero.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

/// Shared control for pull-request background work. Held behind an `Arc` by the
/// engine and by the poller thread.
#[derive(Debug, Default)]
pub struct PrSyncControl {
    state: Mutex<PrSyncState>,
    /// When the newest answers applied for each agent were asked.
    applied_asks: Mutex<HashMap<String, AppliedAsks>>,
}

/// When the newest information applied for one agent was asked. Only answers
/// that carry information are recorded, so a request that learned nothing never
/// shadows a later-arriving answer that did.
#[derive(Debug, Default)]
struct AppliedAsks {
    /// Per pull request, when the newest answer about it was asked.
    pulls: Vec<(crate::model::PrKey, Instant)>,
    /// When the newest branch records were asked.
    branches: Option<Instant>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PrSyncState {
    /// Whether pull-request work should be running at all. The poller reads it
    /// once per sleep slice; a `false` ends the loop.
    enabled: bool,
    /// Whether a poller loop is live; at most one is live at any time.
    poller_live: bool,
    /// How many poller threads have been started in this process.
    poller_starts: u64,
    /// How many one-shot refreshes have been dispatched in this process.
    refresh_starts: u64,
}

impl PrSyncControl {
    fn lock(&self) -> MutexGuard<'_, PrSyncState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Arms pull-request work and claims the poller slot. Returns whether the
    /// caller must start a poller; on `false` a live one was told to keep going.
    #[must_use]
    pub fn arm(&self) -> bool {
        let mut state = self.lock();
        state.enabled = true;
        if state.poller_live {
            return false;
        }
        state.poller_live = true;
        state.poller_starts += 1;
        true
    }

    /// Disarms pull-request work. A live poller ends its loop on its next slice
    /// and releases the slot there, so a re-arm in that window reuses it.
    pub fn disarm(&self) {
        self.lock().enabled = false;
    }

    /// The poller's per-slice check. Returns `false` once, releasing the slot
    /// in the same critical section, when the loop must end.
    pub(crate) fn poller_should_continue(&self) -> bool {
        let mut state = self.lock();
        if state.enabled {
            return true;
        }
        state.poller_live = false;
        false
    }

    /// Releases the poller slot when the loop ends without a disarm: the event
    /// receiver was dropped, or the thread never started.
    pub(crate) fn poller_stopped(&self) {
        self.lock().poller_live = false;
    }

    /// Record that a one-shot refresh was dispatched.
    pub(crate) fn note_refresh(&self) {
        self.lock().refresh_starts += 1;
    }

    /// Whether an answer about `key` for `session_id`, asked at `asked_at`, may
    /// apply: not when an answer about the same pull request, asked later,
    /// already did. An admitted answer becomes the newest for that pull request.
    pub(crate) fn admit_answer(
        &self,
        session_id: &str,
        key: &crate::model::PrKey,
        asked_at: Instant,
    ) -> bool {
        let mut applied = self.applied();
        let asks = applied.entry(session_id.to_string()).or_default();
        match asks.pulls.iter_mut().find(|(known, _)| known == key) {
            Some((_, newest)) if asked_at < *newest => false,
            Some((_, newest)) => {
                *newest = asked_at;
                true
            }
            None => {
                asks.pulls.push((key.clone(), asked_at));
                true
            }
        }
    }

    /// Whether the branch records a result brought for `session_id`, asked at
    /// `asked_at`, may apply: not when records asked later already did.
    pub(crate) fn admit_branch_records(&self, session_id: &str, asked_at: Instant) -> bool {
        let mut applied = self.applied();
        let newest = &mut applied.entry(session_id.to_string()).or_default().branches;
        match newest {
            Some(known) if asked_at < *known => false,
            _ => {
                *newest = Some(asked_at);
                true
            }
        }
    }

    /// Forget what was applied for a removed agent.
    pub(crate) fn forget_answers(&self, session_id: &str) {
        self.applied().remove(session_id);
    }

    fn applied(&self) -> MutexGuard<'_, HashMap<String, AppliedAsks>> {
        self.applied_asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether pull-request work is armed.
    pub fn is_armed(&self) -> bool {
        self.lock().enabled
    }

    /// Whether a poller loop currently holds the slot.
    pub fn poller_is_live(&self) -> bool {
        self.lock().poller_live
    }

    /// How many poller threads have been started in this process.
    pub fn poller_starts(&self) -> u64 {
        self.lock().poller_starts
    }

    /// How many one-shot refreshes have been dispatched in this process.
    pub fn refresh_starts(&self) -> u64 {
        self.lock().refresh_starts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_asked_before_the_newest_applied_one_about_the_same_pull_request_is_not_admitted() {
        let control = PrSyncControl::default();
        let base = Instant::now();
        let at = |secs| base + std::time::Duration::from_secs(secs);
        let one = crate::model::PrKey::new("github.com", "o/r", 1);
        let two = crate::model::PrKey::new("github.com", "o/r", 2);
        assert!(control.admit_answer("s1", &one, at(2)));
        assert!(
            !control.admit_answer("s1", &one, at(1)),
            "older than the newest"
        );
        assert!(
            control.admit_answer("s1", &one, at(3)),
            "newer than the newest"
        );
        assert!(
            !control.admit_answer("s1", &one, at(2)),
            "the newest moved on"
        );
        assert!(
            control.admit_answer("s1", &two, at(1)),
            "another pull request"
        );
        assert!(
            control.admit_answer("s2", &one, at(1)),
            "another agent's record"
        );
        control.forget_answers("s1");
        assert!(control.admit_answer("s1", &one, at(1)), "a forgotten agent");
    }

    #[test]
    fn branch_records_asked_before_the_newest_applied_ones_are_not_admitted() {
        let control = PrSyncControl::default();
        let base = Instant::now();
        let at = |secs| base + std::time::Duration::from_secs(secs);
        assert!(control.admit_branch_records("s1", at(2)));
        assert!(!control.admit_branch_records("s1", at(1)));
        assert!(control.admit_branch_records("s1", at(3)));
        assert!(control.admit_branch_records("s2", at(1)));
    }

    #[test]
    fn arming_twice_claims_the_poller_slot_once() {
        let control = PrSyncControl::default();
        assert!(control.arm(), "the first arm must spawn a poller");
        assert!(!control.arm(), "a second arm must not spawn another poller");
        assert_eq!(control.poller_starts(), 1);
        assert!(control.is_armed());
    }

    #[test]
    fn a_re_arm_inside_the_pollers_read_window_neither_duplicates_nor_strands() {
        // The exact sequence a bare AtomicBool got wrong: disarm and re-arm
        // both land before the sleeping poller reads the flag.
        let control = PrSyncControl::default();
        assert!(control.arm());
        control.disarm();
        assert!(
            !control.arm(),
            "the poller that is still live must be reused, not duplicated",
        );
        assert!(
            control.poller_should_continue(),
            "and it must see the re-enable and keep running, not exit into nothing",
        );
        assert_eq!(control.poller_starts(), 1);
    }

    #[test]
    fn a_poller_that_has_ended_releases_the_slot_for_a_replacement() {
        let control = PrSyncControl::default();
        assert!(control.arm());
        control.disarm();
        assert!(!control.poller_should_continue(), "the loop ends");
        assert!(!control.poller_is_live());
        assert!(control.arm(), "a later enable starts a fresh poller");
        assert_eq!(control.poller_starts(), 2);
    }
}
