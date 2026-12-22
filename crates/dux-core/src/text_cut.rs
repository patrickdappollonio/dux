//! The one rule for cutting a text that does not fit, such as an agent's name
//! in a row: at a whole word whenever a whole word fits, mid-word only when none
//! does, and never inside a character a person sees as one.
//!
//! The browser's `lib/nameCut.ts` is the twin, pinned by
//! `tests/fixtures/name_cut_cross_language.json`.

use unicode_segmentation::UnicodeSegmentation as _;

/// The mark a cut text ends in.
pub const ELLIPSIS: &str = "…";

/// `text` cut to fit `budget` as measured by `width`, with [`ELLIPSIS`] after a cut.
///
/// `width` is the only thing that differs by place: display columns in the
/// terminal UI, a character count elsewhere. In order:
/// 1. `text` fits: it is returned unchanged.
/// 2. The longest run of whole words, split at graphemes of only whitespace,
///    that fits with the mark.
/// 3. No whole word fits: the longest run of whole grapheme clusters that fits
///    with the mark, without the whitespace graphemes at its end.
/// 4. Not even one fits: the mark alone if it fits, else nothing.
pub fn ellipsize_words(text: &str, budget: usize, width: impl Fn(&str) -> usize) -> String {
    if width(text) <= budget {
        return text.to_owned();
    }
    let fits = |prefix: &str| width(&format!("{prefix}{ELLIPSIS}")) <= budget;
    let graphemes: Vec<(usize, &str)> = text.grapheme_indices(true).collect();
    let word_ends = graphemes
        .iter()
        .zip(graphemes.iter().skip(1).map(Some).chain([None]))
        .filter(|&(&(_, grapheme), next)| {
            !is_space(grapheme) && next.is_none_or(|&(_, next)| is_space(next))
        })
        .map(|(&(index, grapheme), _)| index + grapheme.len());
    if let Some(end) = word_ends
        .map(|end| &text[..end])
        .take_while(|prefix| fits(prefix))
        .last()
    {
        return format!("{end}{ELLIPSIS}");
    }
    if let Some(prefix) = graphemes
        .iter()
        .map(|&(index, grapheme)| &text[..index + grapheme.len()])
        .take_while(|prefix| fits(prefix))
        .last()
    {
        return format!("{}{ELLIPSIS}", trim_end_spaces(prefix));
    }
    if width(ELLIPSIS) <= budget {
        ELLIPSIS.to_owned()
    } else {
        String::new()
    }
}

/// Whether `grapheme` is only whitespace, so it separates words. A grapheme
/// that joins whitespace to something else is part of a word.
fn is_space(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

/// `text` without the whitespace graphemes at its end.
fn trim_end_spaces(text: &str) -> &str {
    let end = text
        .grapheme_indices(true)
        .rev()
        .find(|&(_, grapheme)| !is_space(grapheme))
        .map_or(0, |(index, grapheme)| index + grapheme.len());
    &text[..end]
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    struct Fixture {
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        text: String,
        budget: usize,
        measure: String,
        cut: String,
    }

    /// The fixture's stand-in for display columns, defined the same way in
    /// `lib/nameCut.test.ts`: a grapheme is 2 when its first character is in
    /// one of these ranges.
    fn columns(text: &str) -> usize {
        text.graphemes(true)
            .map(|grapheme| {
                let first = grapheme.chars().next().map_or(0, u32::from);
                let wide = matches!(
                    first,
                    0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFF00..=0xFF60
                        | 0x1_F300..=0x1_FAFF
                );
                if wide { 2 } else { 1 }
            })
            .sum()
    }

    #[test]
    fn texts_are_cut_as_the_shared_fixture_says() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/name_cut_cross_language.json");
        let fixture: Fixture =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for case in fixture.cases {
            let cut = match case.measure.as_str() {
                "chars" => ellipsize_words(&case.text, case.budget, |s| s.chars().count()),
                "graphemes" => {
                    ellipsize_words(&case.text, case.budget, |s| s.graphemes(true).count())
                }
                "columns" => ellipsize_words(&case.text, case.budget, columns),
                other => panic!("unknown measure {other}"),
            };
            assert_eq!(
                cut, case.cut,
                "{:?} in {} {}",
                case.text, case.budget, case.measure
            );
        }
    }
}
