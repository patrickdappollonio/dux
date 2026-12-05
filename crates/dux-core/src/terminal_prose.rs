//! The question and the warning for closing a terminal or a row of terminals,
//! built once as prose for both surfaces and pinned by `tests/fixtures/prose_cross_language.json`.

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

/// "<command> is running in <tab> and will be killed.", with "this terminal"
/// in place of `tab` when it is `None`, the one terminal closed on its own.
pub fn terminal_running_prose(command: &str, tab: Option<&str>) -> Prose {
    let prose = Prose::new().name(command).text(" is running in ");
    match tab {
        Some(tab) => prose.name(tab),
        None => prose.text("this terminal"),
    }
    .text(" and will be killed.")
}
