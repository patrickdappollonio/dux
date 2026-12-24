//! What dux says about a terminal or an agent's tab a person closed whose
//! program has not exited yet, built once as prose for both surfaces.

use crate::prose::Prose;

/// What is closing, for the sentences about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClosingKind {
    /// A terminal, waiting for its shell.
    Terminal,
    /// An agent's tab, waiting for its program.
    Tab,
}

/// "Terminal <label> is closing: dux is waiting for its shell to exit.", or
/// "The <label> tab is closing: …" for a tab.
pub fn closing_prose(kind: ClosingKind, label: &str) -> Prose {
    state_prose(kind, label, "is closing")
}

fn state_prose(kind: ClosingKind, label: &str, state: &str) -> Prose {
    match kind {
        ClosingKind::Terminal => Prose::new()
            .text("Terminal ")
            .quoted(label)
            .text(format!(" {state}: dux is waiting for its shell to exit.")),
        ClosingKind::Tab => Prose::new().text("The ").name(label).text(format!(
            " tab {state}: dux is waiting for its program to exit."
        )),
    }
}

/// What a person hears when they ask anything of a closing terminal or tab
/// other than its force-stop: that it is already closing, and that closing it
/// again force-stops it.
pub fn already_closing_prose(kind: ClosingKind, label: &str) -> Prose {
    state_prose(kind, label, "is already closing").text(" Close it again to force-stop it now.")
}

/// "Force-stop terminal <label>?", naming the other tabs of its row when the
/// force-stop takes `tabs` of them.
pub fn force_stop_terminal_prose(label: &str, tabs: usize) -> Prose {
    let prose = Prose::new().text("Force-stop terminal ").name(label);
    match tabs.saturating_sub(1) {
        0 => prose.text("?"),
        1 => prose.text(" and its other tab?"),
        more => prose.text(format!(" and its other {more} tabs?")),
    }
}

/// What a force-stop of a closing terminal, or of a row whose tabs are all
/// closing, does that the close did not.
pub fn force_stop_terminal_note() -> Prose {
    Prose::new().text(
        "It is already closing. dux stops it now instead of waiting for it to exit, and \
         anything still running in it is gone.",
    )
}

/// What closing a row with `closing` tabs already closing does to them.
pub fn row_closing_tabs_note(closing: usize) -> Prose {
    Prose::new().text(match closing {
        1 => "One of them is already closing; closing the row force-stops it.".to_string(),
        more => format!("{more} of them are already closing; closing the row force-stops them."),
    })
}

/// "Force-stop the <tab> tab on <agent>?"
pub fn force_stop_tab_prose(tab: &str, agent: &str) -> Prose {
    Prose::new()
        .text("Force-stop the ")
        .name(tab)
        .text(" tab on ")
        .name(agent)
        .text("?")
}

/// What a force-stop of a closing tab does that the close did not.
pub fn force_stop_tab_note() -> Prose {
    Prose::new()
        .text("It is already closing. dux stops its program now instead of waiting for it to exit.")
}
