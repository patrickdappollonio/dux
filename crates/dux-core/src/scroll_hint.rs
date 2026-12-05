//! Whether a scrollable surface has more to show, and in which direction. Pure
//! and shared, so the degenerate cases are settled once for every surface.

/// The furthest offset that still fills the viewport, saturating at 0 when the
/// content is shorter than the viewport.
#[must_use]
pub(crate) fn max_scroll_offset(viewport: usize, total: usize) -> usize {
    total.saturating_sub(viewport)
}

/// Which scroll affordance a surface should show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollHint {
    /// Everything fits (or there is no viewport to fit it in). Nothing to
    /// indicate: a surface that cannot scroll must not suggest that it can.
    NotScrollable,
    /// At the top, with content below.
    MoreBelow,
    /// Somewhere in the middle: content above and below.
    BothWays,
    /// Scrolled to the end, with content above only.
    AtBottom,
}

impl ScrollHint {
    /// Whether the surface can be scrolled at all.
    #[must_use]
    pub fn is_scrollable(self) -> bool {
        !matches!(self, Self::NotScrollable)
    }
}

/// Classify a scrollable surface from `offset`, `viewport` and `total`, all in
/// one unit: wrapped visual lines for paragraph surfaces, whole items for lists.
/// An offset past the last position reads as [`ScrollHint::AtBottom`].
#[must_use]
pub fn scroll_hint(offset: usize, viewport: usize, total: usize) -> ScrollHint {
    if viewport == 0 || total <= viewport {
        return ScrollHint::NotScrollable;
    }
    let max = max_scroll_offset(viewport, total);
    if offset == 0 {
        ScrollHint::MoreBelow
    } else if offset >= max {
        ScrollHint::AtBottom
    } else {
        ScrollHint::BothWays
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_offset_is_the_overflow_and_saturates() {
        assert_eq!(max_scroll_offset(10, 30), 20);
        assert_eq!(max_scroll_offset(10, 10), 0);
        assert_eq!(max_scroll_offset(10, 3), 0);
        assert_eq!(max_scroll_offset(0, 0), 0);
        assert_eq!(max_scroll_offset(usize::MAX, 1), 0);
    }

    #[test]
    fn nothing_to_scroll_when_the_content_fits() {
        // Exactly full, and short of full: both are unscrollable, and the
        // offset is irrelevant because a clamped offset can only be 0.
        for total in 0..=5usize {
            assert_eq!(
                scroll_hint(0, 5, total),
                ScrollHint::NotScrollable,
                "{total} lines in a 5-row viewport must not offer scrolling"
            );
        }
    }

    #[test]
    fn no_viewport_means_no_hint() {
        // A zero-height pane cannot show a marker, and "more below" would be
        // meaningless: nothing is visible to be below.
        assert_eq!(scroll_hint(0, 0, 0), ScrollHint::NotScrollable);
        assert_eq!(scroll_hint(0, 0, 100), ScrollHint::NotScrollable);
        assert_eq!(scroll_hint(50, 0, 100), ScrollHint::NotScrollable);
    }

    #[test]
    fn empty_content_is_never_scrollable() {
        assert_eq!(scroll_hint(0, 1, 0), ScrollHint::NotScrollable);
        assert_eq!(scroll_hint(7, 20, 0), ScrollHint::NotScrollable);
    }

    #[test]
    fn one_row_of_overflow_walks_top_to_bottom() {
        // 6 lines in a 5-row viewport: max offset 1, so there is no middle.
        assert_eq!(scroll_hint(0, 5, 6), ScrollHint::MoreBelow);
        assert_eq!(scroll_hint(1, 5, 6), ScrollHint::AtBottom);
    }

    #[test]
    fn every_offset_of_a_scrollable_surface_is_classified() {
        // 10 lines, 4-row viewport, max offset 6.
        let expected = [
            ScrollHint::MoreBelow,
            ScrollHint::BothWays,
            ScrollHint::BothWays,
            ScrollHint::BothWays,
            ScrollHint::BothWays,
            ScrollHint::BothWays,
            ScrollHint::AtBottom,
        ];
        for (offset, want) in expected.iter().enumerate() {
            assert_eq!(
                scroll_hint(offset, 4, 10),
                *want,
                "offset {offset} of 10 lines in a 4-row viewport"
            );
        }
    }

    #[test]
    fn an_offset_past_the_end_reads_as_the_bottom() {
        // A stale offset (the pane just grew) must agree with what the renderer
        // clamped to and drew, which is the bottom.
        assert_eq!(scroll_hint(7, 4, 10), ScrollHint::AtBottom);
        assert_eq!(scroll_hint(1_000, 4, 10), ScrollHint::AtBottom);
        assert_eq!(scroll_hint(usize::MAX, 4, 10), ScrollHint::AtBottom);
    }

    #[test]
    fn is_scrollable_agrees_with_the_classification() {
        assert!(!ScrollHint::NotScrollable.is_scrollable());
        for hint in [
            ScrollHint::MoreBelow,
            ScrollHint::BothWays,
            ScrollHint::AtBottom,
        ] {
            assert!(hint.is_scrollable(), "{hint:?} means content is off-screen");
        }
    }

    #[test]
    fn single_row_viewport_is_still_classified() {
        assert_eq!(scroll_hint(0, 1, 3), ScrollHint::MoreBelow);
        assert_eq!(scroll_hint(1, 1, 3), ScrollHint::BothWays);
        assert_eq!(scroll_hint(2, 1, 3), ScrollHint::AtBottom);
    }
}
