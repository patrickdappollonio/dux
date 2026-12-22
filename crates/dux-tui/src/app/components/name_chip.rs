//! The name chip: how a name inside a dialog's prose looks. It renders in the
//! body's colors swapped, padded by one cell, with quotes replaced by the chip.

use dux_core::prose::{Prose, ProseSegment};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::theme::Theme;

/// One name as a chip. The padding is an ordinary space; a chip must reach the
/// screen through [`super::wrap_styled_lines`], since ratatui's own `Wrap` breaks
/// it at a pad or between its words.
pub(crate) fn name_chip(name: &str, theme: &Theme) -> Span<'static> {
    Span::styled(format!(" {name} "), theme.name_style())
}

/// One name as a chip inside words drawn in `words`, so it fades as they do
/// (see [`Theme::name_style_in`]).
pub(crate) fn name_chip_in(name: &str, words: Style, theme: &Theme) -> Span<'static> {
    Span::styled(format!(" {name} "), theme.name_style_in(words))
}

/// A sentence as spans: constant words in `text_style`, every name as a chip
/// that fades with them.
/// A name built quoted loses its quotes, because the chip replaces them.
pub(crate) fn prose_spans(prose: &Prose, text_style: Style, theme: &Theme) -> Vec<Span<'static>> {
    prose
        .segments()
        .iter()
        .map(|segment| match segment {
            ProseSegment::Text(text) => Span::styled(text.clone(), text_style),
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
    Line::from(vec![
        Span::styled(label.to_string(), label_style),
        name_chip(name, theme),
    ])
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
                current.push(name_chip_in(name, text_style, theme));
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
        let chip = name_chip("feat/login", &theme());
        assert_eq!(
            chip.content, " feat/login ",
            "the pads are ordinary spaces, so a copied name carries nothing invisible"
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
            assert_eq!(name_chip(name, &theme()).width(), quoted.width(), "{name}");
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
}
