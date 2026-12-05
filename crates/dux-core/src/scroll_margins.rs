//! Tracks the DECSTBM scrolling region a child program has in effect. The
//! terminal engine keeps its region private, so this runs a second parser over
//! the same bytes, and the `pty` tests check the copy against a live terminal.

use alacritty_terminal::vte::ansi::{
    Handler, NamedPrivateMode, PrivateMode, Processor, StdSyncHandler,
};

/// The scrolling region in effect, in grid rows: `start` is the first row and
/// `end` one past its last, the engine's half-open form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScrollRegion {
    pub start: i32,
    pub end: i32,
    pub screen_lines: i32,
}

impl ScrollRegion {
    /// The whole screen, which is what a terminal has until a program narrows it.
    pub(crate) fn full(rows: u16) -> Self {
        Self::full_lines(i32::from(rows))
    }

    /// The whole screen, from a height already measured in grid lines.
    fn full_lines(screen_lines: i32) -> Self {
        Self {
            start: 0,
            end: screen_lines,
            screen_lines,
        }
    }

    /// Whether the region still covers every row.
    pub(crate) fn is_full_screen(&self) -> bool {
        self.start == 0 && self.end == self.screen_lines
    }

    /// The DECSTBM sequence for this region; the whole screen and an empty region
    /// both use the parameterless reset, since a client rejects an inverted pair.
    pub(crate) fn decstbm_sequence(&self) -> String {
        if self.is_full_screen() || self.start >= self.end {
            "\x1b[r".to_string()
        } else {
            format!("\x1b[{};{}r", self.start + 1, self.end)
        }
    }
}

/// The parser callbacks that move the region. Everything else keeps `Handler`'s
/// empty default body.
#[derive(Debug)]
struct RegionObserver {
    region: ScrollRegion,
}

impl RegionObserver {
    /// The region side effect of column mode (DECCOLM), on both polarities: it
    /// goes through `set_scrolling_region` so the engine's clamping stays mirrored.
    fn column_mode(&mut self, mode: PrivateMode) {
        if matches!(mode, PrivateMode::Named(NamedPrivateMode::ColumnMode)) {
            self.set_scrolling_region(1, None);
        }
    }
}

impl Handler for RegionObserver {
    /// Column mode is the only private mode that moves the region, and it moves
    /// it on the way in and on the way out alike.
    fn set_private_mode(&mut self, mode: PrivateMode) {
        self.column_mode(mode);
    }

    fn unset_private_mode(&mut self, mode: PrivateMode) {
        self.column_mode(mode);
    }

    fn set_scrolling_region(&mut self, top: usize, bottom: Option<usize>) {
        // Clamp to the height itself, not the last row, which is how a region can
        // come out empty.
        let bottom = bottom.unwrap_or_else(|| {
            usize::try_from(self.region.screen_lines).expect("a screen has a non-negative height")
        });
        if top >= bottom {
            return;
        }
        let screen_lines = self.region.screen_lines;
        self.region.start = (crate::numeric::grid_i32(top) - 1).min(screen_lines);
        self.region.end = crate::numeric::grid_i32(bottom).min(screen_lines);
    }

    fn reset_state(&mut self) {
        self.region = ScrollRegion::full_lines(self.region.screen_lines);
    }
}

/// Runs a parser over the child's output and keeps the scrolling region it
/// implies.
pub(crate) struct ScrollRegionTracker {
    parser: Processor<StdSyncHandler>,
    observer: RegionObserver,
    /// Both dimensions: only the height reaches the region, but the engine decides
    /// whether a resize touches it by comparing both.
    rows: u16,
    cols: u16,
}

impl ScrollRegionTracker {
    /// A tracker for a terminal of this size that has not been written to.
    pub(crate) fn new(rows: u16, cols: u16) -> Self {
        Self {
            parser: Processor::new(),
            observer: RegionObserver {
                region: ScrollRegion::full(rows),
            },
            rows,
            cols,
        }
    }

    /// Feed the same bytes the terminal is being fed.
    pub(crate) fn advance(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.observer, bytes);
    }

    /// Follow the terminal through a resize, widening the region to the whole screen
    /// at the new height. A size already in effect changes nothing, because the
    /// engine returns before it reaches its region.
    pub(crate) fn resize(&mut self, rows: u16, cols: u16) {
        if self.rows == rows && self.cols == cols {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        self.observer.region = ScrollRegion::full(rows);
    }

    /// The region the child currently has.
    pub(crate) fn region(&self) -> ScrollRegion {
        self.observer.region
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_tracker_has_the_whole_screen() {
        let tracker = ScrollRegionTracker::new(24, 80);
        assert_eq!(tracker.region(), ScrollRegion::full(24));
        assert!(tracker.region().is_full_screen());
    }

    #[test]
    fn the_whole_screen_is_written_as_the_parameterless_reset() {
        assert_eq!(ScrollRegion::full(24).decstbm_sequence(), "\x1b[r");
    }

    #[test]
    fn a_narrowed_region_is_written_as_one_based_inclusive_margins() {
        let mut tracker = ScrollRegionTracker::new(24, 80);
        tracker.advance(b"\x1b[3;20r");
        assert_eq!(tracker.region().decstbm_sequence(), "\x1b[3;20r");
    }

    #[test]
    fn column_mode_widens_the_region_on_both_polarities() {
        for sequence in [&b"\x1b[?3h"[..], &b"\x1b[?3l"[..]] {
            let mut tracker = ScrollRegionTracker::new(24, 80);
            tracker.advance(b"\x1b[3;20r");
            assert_eq!((tracker.region().start, tracker.region().end), (2, 20));
            tracker.advance(sequence);
            assert!(
                tracker.region().is_full_screen(),
                "column mode must widen back to the whole screen, got {:?} for {sequence:?}",
                tracker.region()
            );
        }
    }

    #[test]
    fn another_private_mode_leaves_the_region_alone() {
        // Only column mode moves the region. Bracketed paste is a private mode a
        // program sets routinely, and a handler that widened on any private mode
        // at all would throw the layout away every time one arrived.
        let mut tracker = ScrollRegionTracker::new(24, 80);
        tracker.advance(b"\x1b[3;20r");
        tracker.advance(b"\x1b[?2004h");
        tracker.advance(b"\x1b[?2004l");
        assert_eq!((tracker.region().start, tracker.region().end), (2, 20));
    }

    #[test]
    fn a_resize_widens_only_when_a_dimension_actually_changed() {
        let mut tracker = ScrollRegionTracker::new(24, 80);
        tracker.advance(b"\x1b[3;20r");

        tracker.resize(24, 80);
        assert_eq!(
            (tracker.region().start, tracker.region().end),
            (2, 20),
            "a resize to the size already in effect must move nothing"
        );

        // Width alone is still a resize.
        tracker.resize(24, 100);
        assert!(tracker.region().is_full_screen());

        // And so is height alone, at the new height.
        tracker.advance(b"\x1b[3;20r");
        tracker.resize(10, 100);
        assert_eq!(tracker.region(), ScrollRegion::full(10));
    }

    #[test]
    fn an_empty_region_is_written_as_the_whole_screen() {
        let region = ScrollRegion {
            start: 24,
            end: 24,
            screen_lines: 24,
        };
        assert!(!region.is_full_screen());
        assert_eq!(region.decstbm_sequence(), "\x1b[r");
    }
}
