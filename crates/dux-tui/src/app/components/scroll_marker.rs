//! The one-cell scroll-direction marker, shared by every scrollable surface: its
//! glyph in the right border column, its unit chosen by the caller.

use dux_core::scroll_hint::{ScrollHint, scroll_hint};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

/// Which way there is more to see, in one cell of chrome that never needs sizing.
pub(crate) const MARKER_GLYPHS: [&str; 3] = ["↓", "↑", "↕"];

/// The glyph for a classification, or `None` when the surface cannot scroll.
pub(crate) fn scroll_marker_glyph(hint: ScrollHint) -> Option<&'static str> {
    match hint {
        ScrollHint::NotScrollable => None,
        ScrollHint::MoreBelow => Some(MARKER_GLYPHS[0]),
        ScrollHint::AtBottom => Some(MARKER_GLYPHS[1]),
        ScrollHint::BothWays => Some(MARKER_GLYPHS[2]),
    }
}

/// Where the marker goes: the surface's right border column, on the content
/// pane's last row. `content` must be inside `area`'s border ring.
pub(crate) fn scroll_marker_rect(area: Rect, content: Rect) -> Rect {
    let x = area.x + area.width.saturating_sub(1);
    let y = content.y + content.height.saturating_sub(1);
    Rect::new(x, y, 1, 1)
}

/// Draw the marker for `content` inside `area`, if there is anything to indicate.
/// `offset`, `viewport` and `total` share one unit: wrapped rows for a paragraph,
/// whole items for a list.
pub(crate) fn render_scroll_marker(
    frame: &mut Frame<'_>,
    area: Rect,
    content: Rect,
    offset: usize,
    viewport: usize,
    total: usize,
    color: Color,
) {
    if content.width == 0 || content.height == 0 {
        return;
    }
    let Some(glyph) = scroll_marker_glyph(scroll_hint(offset, viewport, total)) else {
        return;
    };
    let cell = scroll_marker_rect(area, content);
    // A pane laid out at the screen edge can put the border column off-frame;
    // an empty intersection renders nothing rather than painting a wrapped cell.
    let cell = cell.intersection(frame.area());
    if cell.is_empty() {
        return;
    }
    Paragraph::new(Line::from(Span::styled(glyph, Style::default().fg(color))))
        .render(cell, frame.buffer_mut());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glyph_says_which_way_there_is_more() {
        assert_eq!(scroll_marker_glyph(ScrollHint::NotScrollable), None);
        assert_eq!(scroll_marker_glyph(ScrollHint::MoreBelow), Some("↓"));
        assert_eq!(scroll_marker_glyph(ScrollHint::AtBottom), Some("↑"));
        assert_eq!(scroll_marker_glyph(ScrollHint::BothWays), Some("↕"));
    }

    #[test]
    fn the_marker_cell_is_the_border_column_beside_the_content() {
        // Every glyph the classifier produces is in the table the border tests scan.
        for hint in [
            ScrollHint::MoreBelow,
            ScrollHint::AtBottom,
            ScrollHint::BothWays,
        ] {
            let glyph = scroll_marker_glyph(hint).expect("scrollable");
            assert!(MARKER_GLYPHS.contains(&glyph));
        }

        let area = Rect::new(4, 2, 30, 12);
        let content = Rect::new(area.x + 1, area.y + 1, area.width - 2, 8);
        let cell = scroll_marker_rect(area, content);
        assert_eq!(cell.x, area.x + area.width - 1, "right border column");
        assert!(
            cell.x >= content.x + content.width,
            "the marker must never land inside the content pane"
        );
        assert!(
            cell.x < area.x + area.width,
            "and never outside the surface"
        );
        assert_eq!(cell.y, content.y + content.height - 1, "content's last row");
    }

    #[test]
    fn degenerate_geometry_does_not_wrap_around() {
        // Zero-sized panes are laid out on tiny terminals, so the arithmetic must saturate.
        let cell = scroll_marker_rect(Rect::new(0, 0, 0, 0), Rect::new(0, 0, 0, 0));
        assert_eq!((cell.x, cell.y), (0, 0));
    }
}
