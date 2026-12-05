//! Terminal-window focus tracking for attention "viewed" gating.
//!
//! The TUI stamps the focused agent tab as viewed once per tick, which clears its
//! needs-attention flag and suppresses new ones for a short engaged window. That
//! is correct only while the user is looking at the terminal, so focus loss stops
//! the stamp, and a refocus holds a short grace before the indicator clears.
//!
//! A pure state machine over the host's DEC mode 1004 focus reports (`ESC [ I` /
//! `ESC [ O`), free of I/O so the grace semantics can be tested with explicit
//! `Instant`/`Duration` arithmetic. It runs on wall-clock time, not tick counts.
//!
//! Core-owned: the TUI drives it from crossterm focus events, and
//! [`within_attention_grace`] is the cross-language twin of the web's
//! `withinAttentionGrace`, pinned by shared test vectors.

use std::time::{Duration, Instant};

/// Whether `elapsed` since a genuine refocus is still within the attention grace
/// window. `None` is no transition (fail open, no grace), and a zero grace
/// disables the delay; the boundary is exclusive (`elapsed < grace`).
///
/// The web's `withinAttentionGrace` uses the same semantics, in milliseconds.
pub(crate) fn within_attention_grace(elapsed: Option<Duration>, grace: Duration) -> bool {
    match elapsed {
        Some(elapsed) => grace > Duration::ZERO && elapsed < grace,
        None => false,
    }
}

/// Terminal-window focus as reported by the host via DEC mode 1004.
///
/// Fail-open: until the first focus event is seen, dux assumes focused.
#[derive(Debug, Clone)]
pub struct TerminalFocus {
    /// Assumed focused until a `FocusLost` event.
    focused: bool,
    /// Fail-open guard: stays `false` until the first focus event is observed.
    ever_saw_focus_event: bool,
    /// Set on a genuine unfocused->focused transition; starts the grace window.
    regained_at: Option<Instant>,
}

impl Default for TerminalFocus {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalFocus {
    /// A fresh state that fails open (assumes focused, no grace pending).
    pub fn new() -> Self {
        Self {
            focused: true,
            ever_saw_focus_event: false,
            regained_at: None,
        }
    }

    /// Record a `FocusGained` report. A genuine unfocused->focused transition
    /// starts the grace window from `now`; a duplicate while already focused is a
    /// no-op, and a first-ever gain just confirms the fail-open assumption.
    pub fn on_focus_gained(&mut self, now: Instant) {
        debug_assert!(self.focused || self.ever_saw_focus_event);
        if self.ever_saw_focus_event && !self.focused {
            self.regained_at = Some(now);
        }
        self.focused = true;
        self.ever_saw_focus_event = true;
    }

    /// Record a `FocusLost` report: we are unfocused and any pending grace is
    /// discarded (a later regain starts a fresh grace).
    pub fn on_focus_lost(&mut self) {
        self.focused = false;
        self.ever_saw_focus_event = true;
        self.regained_at = None;
    }

    /// Whether the per-tick viewed stamp should fire now: true before any focus
    /// event (fail open) and at or past the grace boundary, false while unfocused
    /// or inside the grace. A zero grace resumes stamping immediately; this is
    /// pure `&self`.
    pub fn should_stamp_viewed(&self, now: Instant, grace: Duration) -> bool {
        if !self.ever_saw_focus_event {
            return true;
        }
        if !self.focused {
            return false;
        }
        // Suppress while still inside the grace window after a genuine refocus.
        // The grace math is the shared `within_attention_grace` (twin of the web).
        let elapsed = self.regained_at.map(|at| now.duration_since(at));
        !within_attention_grace(elapsed, grace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_open_before_any_focus_event_stamps() {
        let focus = TerminalFocus::new();
        let now = Instant::now();
        assert!(focus.should_stamp_viewed(now, Duration::from_secs(3)));
        assert!(focus.should_stamp_viewed(now, Duration::ZERO));
    }

    #[test]
    fn focus_lost_stops_stamping() {
        let mut focus = TerminalFocus::new();
        focus.on_focus_lost();
        assert!(!focus.should_stamp_viewed(Instant::now(), Duration::from_secs(3)));
    }

    #[test]
    fn first_focus_gained_without_prior_loss_stamps_immediately() {
        let mut focus = TerminalFocus::new();
        let now = Instant::now();
        focus.on_focus_gained(now);
        // No grace was started because this only confirmed the fail-open state.
        assert!(focus.should_stamp_viewed(now, Duration::from_secs(3)));
    }

    #[test]
    fn refocus_within_grace_suppresses_stamping() {
        let mut focus = TerminalFocus::new();
        let grace = Duration::from_secs(3);
        focus.on_focus_lost();
        let t = Instant::now();
        focus.on_focus_gained(t);
        assert!(!focus.should_stamp_viewed(
            (t + grace).checked_sub(Duration::from_millis(1)).unwrap(),
            grace
        ));
    }

    #[test]
    fn refocus_at_grace_boundary_resumes_stamping() {
        let mut focus = TerminalFocus::new();
        let grace = Duration::from_secs(3);
        focus.on_focus_lost();
        let t = Instant::now();
        focus.on_focus_gained(t);
        assert!(focus.should_stamp_viewed(t + grace, grace));
    }

    #[test]
    fn refocus_after_grace_stamps() {
        let mut focus = TerminalFocus::new();
        let grace = Duration::from_secs(3);
        focus.on_focus_lost();
        let t = Instant::now();
        focus.on_focus_gained(t);
        assert!(focus.should_stamp_viewed(t + Duration::from_secs(30), grace));
    }

    #[test]
    fn zero_grace_stamps_immediately_on_refocus() {
        let mut focus = TerminalFocus::new();
        focus.on_focus_lost();
        let t = Instant::now();
        focus.on_focus_gained(t);
        assert!(focus.should_stamp_viewed(t, Duration::ZERO));
    }

    #[test]
    fn focus_lost_during_grace_suppresses_and_clears_grace() {
        let mut focus = TerminalFocus::new();
        let grace = Duration::from_secs(3);
        focus.on_focus_lost();
        let t0 = Instant::now();
        focus.on_focus_gained(t0);
        // Lost again mid-grace: unfocused, so no stamping and grace cleared.
        focus.on_focus_lost();
        assert!(!focus.should_stamp_viewed(t0 + Duration::from_millis(1), grace));

        // A later regain starts a fresh grace from the new instant.
        let t1 = t0 + Duration::from_secs(10);
        focus.on_focus_gained(t1);
        assert!(!focus.should_stamp_viewed(
            (t1 + grace).checked_sub(Duration::from_millis(1)).unwrap(),
            grace
        ));
        assert!(focus.should_stamp_viewed(t1 + grace, grace));
    }

    // ── SHARED VECTORS with viewedPing.test.ts `withinAttentionGrace` ──────────
    // The web works in raw ms; these cases mirror it verbatim (a change to the
    // grace math in one language that is not mirrored fails a test on the other).
    #[test]
    fn within_attention_grace_semantics() {
        let grace = Duration::from_millis(3000);
        // No transition observed yet: not in grace (fail open).
        assert!(!within_attention_grace(None, grace));
        // Zero grace disables the delay.
        assert!(!within_attention_grace(
            Some(Duration::from_millis(1)),
            Duration::ZERO
        ));
        // Inside the window suppresses; the boundary is exclusive.
        assert!(within_attention_grace(
            Some(Duration::from_millis(2999)),
            grace
        ));
        assert!(!within_attention_grace(
            Some(Duration::from_millis(3000)),
            grace
        ));
    }

    #[test]
    fn duplicate_focus_gained_does_not_restart_grace() {
        let mut focus = TerminalFocus::new();
        let grace = Duration::from_secs(3);
        focus.on_focus_lost();
        let t = Instant::now();
        focus.on_focus_gained(t);
        // A second FocusGained while already focused must not move the grace
        // origin forward.
        focus.on_focus_gained(t + Duration::from_secs(2));
        assert!(focus.should_stamp_viewed(t + grace, grace));
    }
}
