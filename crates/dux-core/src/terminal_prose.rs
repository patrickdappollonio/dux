//! The question that asks before closing a terminal or every tab of a row of
//! terminals, built once as prose for both surfaces.
//!
//! The terminal UI renders it in its close terminal dialog, and the browser's
//! `lib/prose.tsx` builds the same segments for `ConfirmDeleteTerminalDialog`.
//! `tests/fixtures/prose_cross_language.json` pins the two together.

use crate::prose::Prose;

/// "Close <label>?" for one terminal, and "Close all <tabs> tabs of <label>?"
/// for a row of several, where `label` names the row's first tab.
pub fn close_terminal_prose(label: &str, tabs: usize) -> Prose {
    if tabs > 1 {
        Prose::new()
            .text(format!("Close all {tabs} tabs of "))
            .name(label)
            .text("?")
    } else {
        Prose::new().text("Close ").name(label).text("?")
    }
}
