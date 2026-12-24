use crate::numeric::usize_to_u16_wrapping;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::prelude::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget;

use dux_core::prose::Prose;

use super::name_chip::prose_lines;
use super::wrap_lines::{char_display_width, display_width, wrap_styled_lines};
use crate::theme::{Glyphs, Theme};

/// Whether a checkbox is ticked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckMark {
    /// Ticked.
    Checked,
    /// Not ticked.
    Unchecked,
}

impl From<bool> for CheckMark {
    /// Ticked for `true`, the state a box shows for a setting that is on.
    fn from(checked: bool) -> Self {
        if checked {
            Self::Checked
        } else {
            Self::Unchecked
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckboxState {
    Normal,
    Focused,
    /// Cannot be answered: drawn dimmed, and never a focus stop.
    Disabled,
}

impl CheckboxState {
    /// The look of the checkbox at `stop` while focus rests on `current`.
    pub(crate) fn of<T: PartialEq + Copy>(current: T, stop: T) -> Self {
        if current == stop {
            Self::Focused
        } else {
            Self::Normal
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CheckboxLayout {
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) height: u16,
    background: Option<Color>,
}

impl CheckboxLayout {
    pub(crate) fn empty() -> Self {
        Self {
            lines: Vec::new(),
            height: 0,
            background: None,
        }
    }

    pub(crate) fn background(mut self, background: Color) -> Self {
        self.background = Some(background);
        self
    }
}

/// What a checkbox says: plain words, or a sentence that names something and
/// draws each name as the shared chip.
#[derive(Clone, Copy)]
enum CheckboxLabel<'a> {
    Plain(&'a str),
    Prose(&'a Prose, &'a Theme),
}

#[derive(Clone)]
pub(crate) struct Checkbox<'a> {
    label: CheckboxLabel<'a>,
    checked: bool,
    state: CheckboxState,
    glyphs: &'static Glyphs,
}

impl<'a> Checkbox<'a> {
    const PREFIX: &'static str = " ";
    const GAP: &'static str = " ";
    const INDENT: &'static str = "     ";

    pub(crate) const fn indent() -> &'static str {
        Self::INDENT
    }

    pub(crate) fn new(label: &'a str, glyphs: &'static Glyphs) -> Self {
        Self {
            label: CheckboxLabel::Plain(label),
            checked: false,
            state: CheckboxState::Normal,
            glyphs,
        }
    }

    /// A checkbox whose label names something: every name in `prose` renders
    /// as the name chip, the words around it in the label style.
    pub(crate) fn with_prose(prose: &'a Prose, theme: &'a Theme, glyphs: &'static Glyphs) -> Self {
        Self {
            label: CheckboxLabel::Prose(prose, theme),
            checked: false,
            state: CheckboxState::Normal,
            glyphs,
        }
    }

    /// The box, three cells wide in either glyph set.
    fn marker(&self) -> String {
        let glyphs = self.glyphs;
        let mark = if self.checked {
            glyphs.checkbox_checked
        } else {
            glyphs.checkbox_unchecked
        };
        format!("{}{mark}{}", glyphs.checkbox_open, glyphs.checkbox_close)
    }

    pub(crate) fn checked(mut self, mark: CheckMark) -> Self {
        self.checked = mark == CheckMark::Checked;
        self
    }

    pub(crate) fn state(mut self, state: CheckboxState) -> Self {
        self.state = state;
        self
    }

    /// How many rows the checkbox takes at `max_width`, laid out in its own
    /// marker and label styles.
    pub(crate) fn height_at(&self, max_width: u16) -> u16 {
        self.layout(
            max_width,
            self.marker_style(Style::default()),
            self.label_style(Style::default()),
        )
        .height
    }

    pub(crate) fn layout(
        &self,
        max_width: u16,
        marker_style: Style,
        label_style: Style,
    ) -> CheckboxLayout {
        if max_width == 0 {
            return CheckboxLayout::empty();
        }

        let indent_width = display_width(Self::INDENT);
        let available = usize::from(max_width);
        let label_width = available.saturating_sub(indent_width).max(1);
        let rows: Vec<Vec<Span<'static>>> = match self.label {
            CheckboxLabel::Plain(label) => wrap_checkbox_label(label, label_width)
                .into_iter()
                .map(|text| vec![Span::styled(text, label_style)])
                .collect(),
            CheckboxLabel::Prose(prose, theme) => {
                let sentence = prose_lines(prose, "", label_style, theme);
                let wrapped = wrap_styled_lines(&sentence, label_width);
                if wrapped.is_empty() {
                    vec![Vec::new()]
                } else {
                    wrapped.into_iter().map(|line| line.spans).collect()
                }
            }
        };
        let marker = self.marker();
        let mut lines = Vec::with_capacity(rows.len().max(1));

        for (index, row) in rows.into_iter().enumerate() {
            let mut spans = if index == 0 {
                vec![
                    Span::raw(Self::PREFIX),
                    Span::styled(marker.clone(), marker_style),
                    Span::raw(Self::GAP),
                ]
            } else {
                vec![Span::raw(Self::INDENT)]
            };
            spans.extend(row);
            lines.push(Line::from(spans));
        }

        CheckboxLayout {
            height: usize_to_u16_wrapping(lines.len()),
            lines,
            background: None,
        }
    }

    pub(crate) fn inline_prefix(&self, marker_style: Style) -> Vec<Span<'static>> {
        vec![
            Span::raw(Self::PREFIX),
            Span::styled(self.marker(), self.marker_style(marker_style)),
            Span::raw(Self::GAP),
        ]
    }

    pub(crate) fn marker_style(&self, base_marker_style: Style) -> Style {
        match self.state {
            CheckboxState::Normal => base_marker_style,
            CheckboxState::Focused => base_marker_style.add_modifier(Modifier::BOLD),
            CheckboxState::Disabled => base_marker_style.add_modifier(Modifier::DIM),
        }
    }

    pub(crate) fn label_style(&self, base_label_style: Style) -> Style {
        match self.state {
            CheckboxState::Normal => base_label_style,
            CheckboxState::Focused => base_label_style.add_modifier(Modifier::BOLD),
            CheckboxState::Disabled => base_label_style.add_modifier(Modifier::DIM),
        }
    }
}

impl Widget for CheckboxLayout {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Never index past the buffer: a caller on a tiny screen can hand in a
        // rect that reaches beyond it.
        let area = area.intersection(buf.area);
        let clear_style = self
            .background
            .map_or_default(|background| Style::default().bg(background));
        for clear_offset in 0..area.height {
            let y = area.y.saturating_add(clear_offset);
            for x_offset in 0..area.width {
                let cell = &mut buf[(area.x.saturating_add(x_offset), y)];
                cell.reset();
                cell.set_style(clear_style);
            }
        }

        for (offset, line) in self.lines.into_iter().enumerate() {
            let y = area.y.saturating_add(usize_to_u16_wrapping(offset));
            if y >= area.y.saturating_add(area.height) {
                break;
            }
            line.render(
                Rect {
                    x: area.x,
                    y,
                    width: area.width,
                    height: 1,
                },
                buf,
            );
        }
    }
}

fn wrap_checkbox_label(label: &str, max_width: usize) -> Vec<String> {
    if label.is_empty() {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    for paragraph in label.split('\n') {
        let mut current = String::new();
        let mut current_width = 0usize;
        for word in paragraph.split_whitespace() {
            let word_width = display_width(word);
            if current.is_empty() {
                if word_width <= max_width {
                    current.push_str(word);
                    current_width = word_width;
                } else {
                    push_broken_word_lines(word, max_width, &mut lines);
                }
                continue;
            }

            let next_width = current_width + 1 + word_width;
            if next_width <= max_width {
                current.push(' ');
                current.push_str(word);
                current_width = next_width;
            } else {
                lines.push(std::mem::take(&mut current));
                current_width = 0;
                if word_width <= max_width {
                    current.push_str(word);
                    current_width = word_width;
                } else {
                    push_broken_word_lines(word, max_width, &mut lines);
                }
            }
        }

        if !current.is_empty() {
            lines.push(current);
        } else if paragraph.is_empty() {
            lines.push(String::new());
        }
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn push_broken_word_lines(word: &str, max_width: usize, lines: &mut Vec<String>) {
    let mut chunk = String::new();
    let mut chunk_width = 0usize;
    for ch in word.chars() {
        let width = char_display_width(ch);
        if !chunk.is_empty() && chunk_width + width > max_width {
            lines.push(std::mem::take(&mut chunk));
            chunk_width = 0;
        }
        chunk.push(ch);
        chunk_width += width;
    }
    if !chunk.is_empty() {
        lines.push(chunk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_label_wraps_by_display_width() {
        for label in ["漢字漢字", "ab 漢字漢字"] {
            let checkbox = Checkbox::new(label, &Glyphs::PLAIN);
            let layout = checkbox.layout(9, Style::default(), Style::default());
            for line in &layout.lines {
                let width: usize = line
                    .spans
                    .iter()
                    .map(|span| super::super::wrap_lines::display_width(&span.content))
                    .sum();
                assert!(width <= 9, "{label:?} painted a {width}-column row");
            }
        }
    }

    #[test]
    fn checkbox_wraps_label_with_continuation_indent() {
        let checkbox = Checkbox::new("Also delete the worktree and branch", &Glyphs::PLAIN)
            .checked(CheckMark::Unchecked)
            .state(CheckboxState::Normal);

        let layout = checkbox.layout(20, Style::default(), Style::default());

        assert_eq!(layout.height, 3);
        assert_eq!(layout.lines.len(), 3);
        assert_eq!(layout.lines[0].spans[0].content.as_ref(), " ");
        assert_eq!(layout.lines[0].spans[1].content.as_ref(), "[ ]");
        assert_eq!(layout.lines[1].spans[0].content.as_ref(), "     ");
        assert_eq!(layout.lines[2].spans[0].content.as_ref(), "     ");
    }

    #[test]
    fn checkbox_focus_boldens_label_and_marker() {
        let marker = Style::default();
        let label = Style::default();
        let focused = Checkbox::new("Label", &Glyphs::PLAIN).state(CheckboxState::Focused);

        assert!(
            focused
                .marker_style(marker)
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert!(
            focused
                .label_style(label)
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }

    /// The box is the glyph set's: the bracketed ASCII box in the plain set, the
    /// Nerd box between two blanks in the Nerd one, three cells in both, in the
    /// inline prefix and the laid-out row alike.
    #[test]
    fn checkbox_marker_is_the_glyph_sets_box_three_cells_wide() {
        for (glyphs, unchecked_box, checked_box) in [
            (&Glyphs::PLAIN, "[ ]", "[x]"),
            (&Glyphs::NERD, " \u{F096} ", " \u{F14A} "),
        ] {
            for (mark, expected) in [
                (CheckMark::Unchecked, unchecked_box),
                (CheckMark::Checked, checked_box),
            ] {
                let checkbox = Checkbox::new("Label", glyphs).checked(mark);
                let inline = checkbox.inline_prefix(Style::default());
                assert_eq!(inline[1].content.as_ref(), expected);
                let layout = checkbox.layout(20, Style::default(), Style::default());
                assert_eq!(layout.lines[0].spans[1].content.as_ref(), expected);
                assert_eq!(
                    super::super::wrap_lines::display_width(expected),
                    3,
                    "{expected:?}"
                );
            }
        }
    }

    /// A label that names something keeps the name as a chip on the row it
    /// lands on, with the label's own style on the words around it, and the
    /// marker and indent geometry of a plain label.
    #[test]
    fn a_prose_label_draws_its_names_as_chips_and_wraps_with_the_same_indent() {
        let theme = crate::theme::Theme::default_dark();
        let prose = dux_core::prose::Prose::new()
            .text("Also delete the branch ")
            .name("feat/login");
        let label_style = Style::default().fg(Color::Yellow);
        let layout = Checkbox::with_prose(&prose, &theme, &Glyphs::PLAIN)
            .checked(CheckMark::Checked)
            .layout(24, Style::default(), label_style);

        let rows: Vec<String> = layout
            .lines
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        assert_eq!(
            rows,
            vec![" [x] Also delete the", "     branch  feat/login "]
        );
        assert_eq!(layout.height, 2);
        let chip = layout.lines[1]
            .spans
            .iter()
            .find(|span| span.content.contains("feat/login"))
            .expect("the name is on the second row");
        assert_eq!(chip.style, theme.name_style());
        assert_eq!(layout.lines[0].spans[3].style, label_style);
    }

    #[test]
    fn checkbox_indent_width_matches_indent_text() {
        assert_eq!(Checkbox::indent().chars().count(), 5);
    }

    #[test]
    fn checkbox_render_preserves_configured_background() {
        let layout = Checkbox::new("Label", &Glyphs::PLAIN)
            .layout(
                12,
                Style::default().fg(Color::Yellow),
                Style::default().fg(Color::White),
            )
            .background(Color::Rgb(12, 34, 56));
        let mut buffer = Buffer::empty(Rect::new(0, 0, 12, 1));

        layout.render(buffer.area, &mut buffer);

        for x in 0..buffer.area.width {
            assert_eq!(buffer[(x, 0)].bg, Color::Rgb(12, 34, 56));
        }
    }
}
