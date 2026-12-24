//! The name chip: how a name inside a dialog's prose looks. It renders in the
//! body's colors swapped, padded by one cell (or closed by rounded ends in
//! those cells with Nerd Font icons on), with quotes replaced by the chip.

use dux_core::prose::{Prose, ProseSegment};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::theme::{Theme, filled_label};

/// One name as a chip, in the spans that draw it. The padding is an ordinary
/// space, or a rounded end with Nerd icons on. A chip must reach the screen
/// through [`super::wrap_styled_lines`], since ratatui's own `Wrap` breaks it
/// at a pad or between its words.
pub(crate) fn name_chip(name: &str, theme: &Theme) -> Vec<Span<'static>> {
    chip_spans(name, theme.name_style(), theme)
}

/// One name as a chip inside words drawn in `words`, so it fades as they do
/// (see [`Theme::name_style_in`]).
pub(crate) fn name_chip_in(name: &str, words: Style, theme: &Theme) -> Vec<Span<'static>> {
    chip_spans(name, theme.name_style_in(words), theme)
}

/// The chip in `chip`, padded or between the theme's rounded ends; the ends
/// keep the chip's marker, so the line wrapper keeps them with the name.
fn chip_spans(name: &str, chip: Style, theme: &Theme) -> Vec<Span<'static>> {
    filled_label(theme.round_ends(), name, chip)
}

/// A sentence as spans: constant words in `text_style`, every name as a chip
/// that fades with them.
/// A name built quoted loses its quotes, because the chip replaces them.
pub(crate) fn prose_spans(prose: &Prose, text_style: Style, theme: &Theme) -> Vec<Span<'static>> {
    prose
        .segments()
        .iter()
        .flat_map(|segment| match segment {
            ProseSegment::Text(text) => vec![Span::styled(text.clone(), text_style)],
            ProseSegment::Name { name, .. } => name_chip_in(name, text_style, theme),
        })
        .collect()
}

/// An info row that names one thing: `label` in `label_style`, then the name
/// as a chip (" Agent:  feat/login ").
pub(crate) fn labelled_name(
    label: &str,
    name: &str,
    label_style: Style,
    theme: &Theme,
) -> Line<'static> {
    let mut spans = vec![Span::styled(label.to_string(), label_style)];
    spans.extend(name_chip(name, theme));
    Line::from(spans)
}

/// A sentence as lines, split at every line break in its words, each line
/// starting with `indent` in `text_style` (the dialogs' one-cell body margin).
pub(crate) fn prose_lines(
    prose: &Prose,
    indent: &str,
    text_style: Style,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let start = || vec![Span::styled(indent.to_string(), text_style)];
    let mut lines = Vec::new();
    let mut current = start();
    for segment in prose.segments() {
        match segment {
            ProseSegment::Text(text) => {
                for (index, piece) in text.split('\n').enumerate() {
                    if index > 0 {
                        lines.push(Line::from(std::mem::replace(&mut current, start())));
                    }
                    if !piece.is_empty() {
                        current.push(Span::styled(piece.to_string(), text_style));
                    }
                }
            }
            ProseSegment::Name { name, .. } => {
                current.extend(name_chip_in(name, text_style, theme));
            }
        }
    }
    lines.push(Line::from(current));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::{Color, Modifier};

    fn theme() -> Theme {
        let mut theme = Theme::default_dark();
        theme.text_fg = Color::Rgb(4, 5, 6);
        theme.overlay_bg = Color::Rgb(1, 2, 3);
        theme
    }

    #[test]
    fn a_name_is_padded_by_one_cell_in_the_dialog_colors_swapped_and_never_bold() {
        let [chip] = name_chip("feat/login", &theme())
            .try_into()
            .expect("one span");
        assert_eq!(
            chip.content, " feat/login ",
            "with the plain icons the pads are ordinary spaces, so a copied name carries nothing invisible"
        );
        // The dialog surface's color on the dialog body text's color.
        assert_eq!(chip.style.fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(chip.style.bg, Some(Color::Rgb(4, 5, 6)));
        assert!(crate::theme::is_name_chip(chip.style));
        assert!(!chip.style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn a_padded_chip_is_as_wide_as_the_quoted_name_it_replaces() {
        for name in ["main", "feat/ünïcode", "日本語"] {
            let quoted = Span::raw(format!("\"{name}\""));
            assert_eq!(
                Line::from(name_chip(name, &theme())).width(),
                quoted.width(),
                "{name}"
            );
        }
    }

    #[test]
    fn prose_becomes_words_in_the_text_style_and_names_as_chips_without_quotes() {
        let text = Style::default().fg(Color::Yellow);
        let prose = Prose::new()
            .text("Delete ")
            .quoted("feat/login")
            .text(" in ")
            .name("~/src/dux")
            .text("?");
        let spans = prose_spans(&prose, text, &theme());
        let contents: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            contents,
            vec!["Delete ", " feat/login ", " in ", " ~/src/dux ", "?"]
        );
        assert_eq!(spans[0].style, text);
        assert_eq!(spans[1].style, theme().name_style());
        assert_eq!(spans[3].style, theme().name_style());
        let rendered: String = contents.concat();
        assert!(!rendered.contains('"'), "{rendered}");
    }

    #[test]
    fn an_info_row_is_its_label_then_the_name_as_a_chip() {
        let label = Style::default().fg(Color::Gray);
        let line = labelled_name(" Agent: ", "feat/login", label, &theme());
        let contents: Vec<&str> = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(contents, vec![" Agent: ", " feat/login "]);
        assert_eq!(line.spans[0].style, label);
        assert_eq!(line.spans[1].style, theme().name_style());
    }

    #[test]
    fn prose_lines_break_at_line_breaks_and_indent_every_line() {
        let prose = Prose::new()
            .text("Recreate at ")
            .name("~/wt")
            .text("?\n\nIf branch ")
            .quoted("main")
            .text(" exists.");
        let lines = prose_lines(&prose, " ", Style::default(), &theme());
        let texts: Vec<String> = lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(
            texts,
            vec![" Recreate at  ~/wt ?", " ", " If branch  main  exists."]
        );
        assert_eq!(lines[2].spans[2].style, theme().name_style());
    }

    fn nerd(mut theme: Theme) -> Theme {
        theme.icons = crate::theme::IconSet::Nerd;
        theme
    }

    fn contents(spans: &[Span<'_>]) -> Vec<String> {
        spans.iter().map(|span| span.content.to_string()).collect()
    }

    #[test]
    fn with_nerd_icons_a_chip_has_rounded_ends_in_place_of_its_pads() {
        let plain = name_chip("feat/login", &theme());
        assert_eq!(contents(&plain), vec![" feat/login "]);

        let spans = name_chip("feat/login", &nerd(theme()));
        assert_eq!(contents(&spans), vec!["\u{E0B6}", "feat/login", "\u{E0B4}"]);
        assert_eq!(spans[1].style, theme().name_style());
        for end in [&spans[0], &spans[2]] {
            assert_eq!(end.style.fg, Some(Color::Rgb(4, 5, 6)), "the chip's fill");
            assert_eq!(
                end.style.bg, None,
                "the surface under it shows around the curve"
            );
            assert!(
                crate::theme::is_name_chip(end.style),
                "an end is part of the chip, so no row breaks beside it"
            );
        }
        for name in ["main", "feat/ünïcode", "日本語"] {
            assert_eq!(
                Line::from(name_chip(name, &nerd(theme()))).width(),
                Line::from(name_chip(name, &theme())).width(),
                "{name}"
            );
        }
    }

    #[test]
    fn a_dimmed_chips_ends_take_its_fill_without_the_dim() {
        let dimmed = Style::default().add_modifier(Modifier::DIM);
        let [plain] = name_chip_in("main", dimmed, &theme())
            .try_into()
            .expect("one span");
        assert_eq!(plain.content, " main ");
        assert!(plain.style.add_modifier.contains(Modifier::DIM));

        let spans = name_chip_in("main", dimmed, &nerd(theme()));
        let body = theme().name_style_in(dimmed);
        assert_eq!(spans[1].style, body, "the letters carry the dim");
        for end in [&spans[0], &spans[2]] {
            assert_eq!(end.style.fg, body.bg);
            assert!(
                !end.style.add_modifier.contains(Modifier::DIM),
                "a terminal never dims the body's background, so a dimmed end would be darker"
            );
        }
    }

    #[test]
    fn a_sentence_never_wraps_between_a_chips_end_and_its_name() {
        let prose = Prose::new()
            .text("Delete the branch ")
            .name("feat/login")
            .text(" now?");
        for (theme, chip) in [
            (theme(), " feat/login "),
            (nerd(theme()), "\u{E0B6}feat/login\u{E0B4}"),
        ] {
            let lines = prose_lines(&prose, "", Style::default(), &theme);
            // The chip starts at column 18 and is 12 wide: no row of 24 holds it.
            let rows = super::super::wrap_styled_lines(&lines, 24);
            let texts: Vec<String> = rows
                .iter()
                .map(|row| row.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            assert_eq!(
                texts,
                vec!["Delete the branch".to_string(), format!("{chip} now?")]
            );
        }
    }

    /// The rows a sentence of `before`, the chip of `name` and " now?" wraps to
    /// at `width`, with Nerd icons on.
    fn nerd_rows(before: &str, name: &str, width: usize) -> Vec<String> {
        let prose = Prose::new().text(before).name(name).text(" now?");
        let lines = prose_lines(&prose, "", Style::default(), &nerd(theme()));
        super::super::wrap_styled_lines(&lines, width)
            .iter()
            .map(|row| row.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn a_chip_one_cell_wider_than_its_row_keeps_a_letter_with_each_end() {
        // The chip is 12 wide: its closing end would start the third row alone.
        assert_eq!(
            nerd_rows("Delete ", "feat/login", 11),
            vec!["Delete", "\u{E0B6}feat/logi", "n\u{E0B4} now?"]
        );
    }

    #[test]
    fn a_one_letter_chip_is_not_split_from_its_opening_end() {
        // The glued word is 12 wide: moving the letter alone would leave the
        // opening end ending the first row.
        assert_eq!(
            nerd_rows("xxxxxxxxx", "a", 11),
            vec!["xxxxxxxxx", "\u{E0B6}a\u{E0B4} now?"]
        );
    }

    #[test]
    fn a_one_wide_character_chip_is_not_split_from_its_opening_end() {
        assert_eq!(
            nerd_rows("xxxxxxxx", "\u{754C}", 11),
            vec!["xxxxxxxx", "\u{E0B6}\u{754C}\u{E0B4} now?"]
        );
    }

    #[test]
    fn a_chip_in_a_row_two_cells_wide_stays_whole_on_one_row() {
        let rows = nerd_rows("", "a", 2);
        assert_eq!(rows[0], "\u{E0B6}a\u{E0B4}");
    }

    #[test]
    fn a_chip_many_rows_wide_keeps_a_letter_with_each_end() {
        // The chip is 3 rows and one cell wide, and the word glued to it fills
        // the first row up to the opening end.
        let name = "abcdefghijklmnopqrstuvwxyz012345";
        let rows = nerd_rows("Delete0123", name, 11);
        assert_eq!(
            rows,
            vec![
                "Delete0123",
                "\u{E0B6}abcdefghij",
                "klmnopqrstu",
                "vwxyz01234",
                "5\u{E0B4} now?",
            ]
        );
    }
}
