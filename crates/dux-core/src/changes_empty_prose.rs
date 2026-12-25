//! What the Changes pane says when it has no agent to show, built once as prose for both
//! surfaces and pinned by `tests/fixtures/prose_cross_language.json`.

use crate::prose::Prose;

/// Why the Changes pane has no agent behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangesEmpty {
    /// Neither an agent nor a terminal is selected.
    Nothing,
    /// A terminal is selected; a terminal has no changes of its own.
    Terminal,
}

/// The pane's heading for `why`.
pub fn changes_empty_title(why: ChangesEmpty) -> Prose {
    Prose::new().text(match why {
        ChangesEmpty::Nothing => "No agent or terminal selected",
        ChangesEmpty::Terminal => "A terminal has no changes to show",
    })
}

/// What a person does to see changes, the same whichever way the pane is empty.
pub fn changes_empty_hint() -> Prose {
    Prose::new().text("Select an agent to see its changes.")
}

/// The refusal a key of the Changes pane answers with when `why` leaves the pane
/// no agent: the heading and the hint as two sentences.
pub fn changes_empty_refusal(why: ChangesEmpty) -> Prose {
    changes_empty_title(why)
        .into_sentence()
        .text(" ")
        .then(changes_empty_hint())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_refusal_is_the_heading_and_the_hint_as_sentences() {
        assert_eq!(
            changes_empty_refusal(ChangesEmpty::Terminal).plain(),
            "A terminal has no changes to show. Select an agent to see its changes."
        );
        assert_eq!(
            changes_empty_refusal(ChangesEmpty::Nothing).plain(),
            "No agent or terminal selected. Select an agent to see its changes."
        );
    }
}
