//! The two first-load screens: the first-run welcome and the post-upgrade
//! what's new, sharing one modal frame and differing only in text and buttons.

use super::mouse_events::wheel_lines;
use super::{App, PromptState};
use crate::keybindings::{Action, BindingScope};
use crate::logger;
use crate::numeric::u32_to_u16_wrapping;
use crate::theme::{RoundEnds, Theme, filled_label};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, MouseEvent, MouseEventKind};
use dux_core::worker::WorkerEvent;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::prelude::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Widget};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::thread;

use crate::app::components::wrap_lines::display_width;
use crate::app::components::{Hint, modal_hint_line, render_scroll_view};
use crate::app::render::centered_rect_exact;
use dux_core::release_notes::ReleaseNotes;
use dux_core::welcome_screen::WelcomeScreen;

/// The braille duck. 33 columns wide, 15 rows tall.
pub(crate) const DUCK: &[&str] = &[
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⣀⣤⠤⣄⣀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⠔⠉⠀⠀⢸⢰⢸⢰⢰⠉⠢⡀⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠀⡔⢰⠀⢸⢰⢸⢸⢸⢸⢸⢸⢸⢸⢈⢦⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⣰⢠⢸⠤⣤⠤⢸⢸⢸⢸⢸⠤⠤⢐⢸⢸⡆⠀⠀⠀⠀⠀⠀⠀",
    "⢠⠀⠀⠀⠀⠀⠀⠀⠀⢹⢸⢸⢸⢸⢸⣤⢰⢲⢤⣄⢸⢸⢸⢸⢸⡇⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠙⡄⠀⠀⠀⠀⠀⠀⠀⣄⢸⢰⣶⣿⣤⣤⣶⣤⣤⣬⣷⡤⢸⣰⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠈⢦⠀⠀⠀⠀⠀⠀⠈⢦⢸⢈⠛⠿⣿⣼⣼⠿⠛⠁⢸⡼⠀⠀⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠸⠉⢻⣍⠉⠤⣀⣠⣤⣾⢸⣿⣿⣿⣶⣾⣾⣿⣿⢸⢸⠓⠤⣄⠀⠀⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠈⠒⠭⣀⢸⢸⢈⢈⢸⢸⢸⠙⠻⢸⢸⢸⠿⠛⢸⢸⢸⢸⢸⢈⠑⢄⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⣼⢸⢸⢈⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⣠⠤⠒⠁⢸⣦⠀⠀⠀",
    "⠀⠀⠀⠀⠀⣿⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢩⡂⢸⢸⣀⣴⣿⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠹⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢉⠉⠉⠁⢸⠃⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⢳⢨⠘⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⢸⣴⢸⢸⢸⢸⡟⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠳⣀⢠⢨⢘⢘⢸⢸⢸⢸⢸⢸⢸⢸⣤⣿⢸⢸⢸⣀⠛⠀⠀⠀⠀⠀",
    "⠀⠀⠀⠀⠀⠀⠀⠀⠀⠈⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠉⠀⠀⠀⠀⠀⠀⠀⠀",
];

/// Visible width of one [`DUCK`] row, in columns.
pub(crate) const ART_WIDTH: u16 = 33;

/// Target modal width in columns. Deliberately wider than a routine dialog
/// because this one carries the art column plus prose.
pub(crate) const MODAL_COLS: u16 = 104;

/// Below this many columns of prose the art column is dropped entirely: a duck
/// plus a 20-column ribbon of text is worse than no duck.
pub(crate) const MIN_PROSE_COLS: u16 = 30;

/// Columns the divider column occupies (`" │ "`).
const RULE_COLS: u16 = 3;

/// One column of padding on each side of the art.
const ART_PADDING: u16 = 2;

/// Whether the art column fits alongside a readable prose column: the art, its
/// padding, the divider, and the minimum prose width together.
pub(crate) fn shows_art(inner_width: u16) -> bool {
    inner_width >= ART_WIDTH + ART_PADDING + RULE_COLS + MIN_PROSE_COLS
}

/// Char-safe greedy word wrap: multi-byte prose and paths would panic under byte
/// slicing, and a word is measured in the columns it is drawn in, so a line of
/// CJK or emoji never runs past `width`. A run with no space to break at is
/// broken between graphemes instead of hanging past the column edge.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;

    if width == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut len = 0usize;
    for word in text.split_whitespace() {
        let wlen = display_width(word);
        // The word fits after the space that separates it from the one before.
        if len > 0 && len + 1 + wlen <= width {
            line.push(' ');
            line.push_str(word);
            len += 1 + wlen;
            continue;
        }
        if len > 0 {
            lines.push(std::mem::take(&mut line));
            len = 0;
        }
        // On a fresh row a word that fits simply starts there.
        if wlen <= width {
            line.push_str(word);
            len = wlen;
            continue;
        }
        // A word wider than any row is broken at grapheme boundaries.
        for grapheme in word.graphemes(true) {
            let gwidth = display_width(grapheme);
            // `len > 0` keeps one glyph wider than the row from looping
            // forever; it overflows the row instead, as the renderer clips it.
            if len + gwidth > width && len > 0 {
                lines.push(std::mem::take(&mut line));
                len = 0;
            }
            line.push_str(grapheme);
            len += gwidth;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// Which of the modal's two buttons has keyboard focus. The first is always the
/// primary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FirstLoadButton {
    Primary,
    Secondary,
}

impl FirstLoadButton {
    /// Focus moves between exactly two buttons, so one toggle covers every
    /// direction.
    pub(crate) fn toggled(self) -> Self {
        match self {
            Self::Primary => Self::Secondary,
            Self::Secondary => Self::Primary,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Primary => 0,
            Self::Secondary => 1,
        }
    }
}

/// Which screen the shared modal is showing, carrying that screen's content.
#[derive(Clone, Debug)]
pub(crate) enum FirstLoadScreen {
    /// First ever launch. Content from [`dux_core::welcome_screen`].
    Welcome(WelcomeScreen),
    /// The recorded version differs from the running one; content from a fetched
    /// [`ReleaseNotes`], boxed because it dwarfs the welcome variant.
    WhatsNew(Box<ReleaseNotes>),
}

#[derive(Clone, Debug)]
pub(crate) struct FirstLoadPrompt {
    pub(crate) screen: FirstLoadScreen,
    pub(crate) scroll: u16,
    pub(crate) focus: FirstLoadButton,
    /// Whether dismissing this screen records the running version as seen; the
    /// stamp happens at dismissal, so an explicit palette look carries `false`.
    pub(crate) mark_seen: bool,
}

/// Whether closing a first-load screen records that it was seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeenNote {
    /// It records it, so the screen does not come back by itself.
    Write,
    /// It records nothing (a screen opened from the palette).
    Skip,
}
impl FirstLoadPrompt {
    pub(crate) fn welcome(screen: WelcomeScreen, seen: SeenNote) -> Self {
        Self {
            screen: FirstLoadScreen::Welcome(screen),
            scroll: 0,
            focus: FirstLoadButton::Primary,
            mark_seen: seen == SeenNote::Write,
        }
    }

    pub(crate) fn whats_new(notes: ReleaseNotes, seen: SeenNote) -> Self {
        Self {
            screen: FirstLoadScreen::WhatsNew(Box::new(notes)),
            scroll: 0,
            focus: FirstLoadButton::Primary,
            mark_seen: seen == SeenNote::Write,
        }
    }

    /// The modal title; the what's-new screen names the fetched release's own
    /// tag, falling back to the running build's version.
    pub(crate) fn title(&self) -> String {
        match &self.screen {
            FirstLoadScreen::Welcome(_) => " Welcome to dux ".to_string(),
            FirstLoadScreen::WhatsNew(notes) => {
                let version = if notes.version.trim().is_empty() {
                    dux_core::display_version()
                } else {
                    notes.version.as_str()
                };
                format!(" What's new in dux {version} ")
            }
        }
    }

    /// Exactly two buttons per screen; the first is the primary, and the
    /// secondary always leaves the screen.
    pub(crate) fn buttons(&self) -> [&'static str; 2] {
        match &self.screen {
            FirstLoadScreen::Welcome(_) => ["Add a project", "Close"],
            FirstLoadScreen::WhatsNew(_) => ["Open full notes", "Close"],
        }
    }

    /// Where the what's-new screen's primary button goes. Not rendered as text:
    /// the button is the link (see [`Self::footer_link`]).
    pub(crate) fn link(&self) -> String {
        match &self.screen {
            FirstLoadScreen::Welcome(_) => dux_core::urls::WEBSITE.to_string(),
            FirstLoadScreen::WhatsNew(notes) => dux_core::release_notes::notes_url(Some(notes)),
        }
    }

    /// The address shown right-aligned and dimmed next to the buttons, or nothing:
    /// only the welcome screen carries one.
    pub(crate) fn footer_link(&self) -> Option<String> {
        match &self.screen {
            FirstLoadScreen::Welcome(_) => Some(dux_core::urls::WEBSITE.to_string()),
            FirstLoadScreen::WhatsNew(_) => None,
        }
    }
}

/// What a first-load button does when activated. Pure, so the mapping is
/// testable without an `App`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FirstLoadAction {
    /// Dismiss the screen and open the project browser.
    AddProject,
    /// Dismiss the screen and open `url` in the default browser.
    OpenUrl(String),
    /// Dismiss the screen and do nothing else.
    Dismiss,
}

pub(crate) fn button_action(prompt: &FirstLoadPrompt) -> FirstLoadAction {
    match (&prompt.screen, prompt.focus) {
        (FirstLoadScreen::Welcome(_), FirstLoadButton::Primary) => FirstLoadAction::AddProject,
        (
            FirstLoadScreen::Welcome(_) | FirstLoadScreen::WhatsNew(_),
            FirstLoadButton::Secondary,
        ) => FirstLoadAction::Dismiss,
        (FirstLoadScreen::WhatsNew(_), FirstLoadButton::Primary) => {
            FirstLoadAction::OpenUrl(prompt.link())
        }
    }
}

/// The semantic colors this modal paints with, all resolved from the active
/// [`Theme`] so no visual value is hardcoded here.
pub(crate) struct FirstLoadColors {
    accent: Color,
    accent_fill: Color,
    on_accent: Color,
    heading: Color,
    body: Color,
    detail: Color,
    dim: Color,
    rule: Color,
    /// The rounded ends a filled button or step number takes in the cells of
    /// its pads, or `None` for the pads.
    ends: Option<RoundEnds>,
}

impl FirstLoadColors {
    pub(crate) fn from_theme(theme: &Theme) -> Self {
        Self {
            accent: theme.title_focused,
            accent_fill: theme.selection_bg,
            on_accent: theme.selection_fg,
            heading: theme.input_label_fg,
            body: theme.help_body_fg,
            detail: theme.hint_desc_fg,
            dim: theme.hint_dim_desc_fg,
            rule: theme.overlay_border,
            ends: theme.round_ends(),
        }
    }

    fn filled(&self) -> Style {
        Style::default()
            .fg(self.on_accent)
            .bg(self.accent_fill)
            .add_modifier(Modifier::BOLD)
    }

    /// `text` filled in the accent, padded or between rounded ends, as wide as
    /// `" {text} "` either way.
    fn filled_pill(&self, text: &str) -> Vec<Span<'static>> {
        filled_label(self.ends, text, self.filled())
    }
}

/// The welcome screen's body: the tagline, the prose paragraphs, then the
/// numbered steps.
pub(crate) fn welcome_lines(
    screen: &WelcomeScreen,
    width: u16,
    colors: &FirstLoadColors,
) -> Vec<Line<'static>> {
    let w = usize::from(width.saturating_sub(1));
    // Wrapped: the tagline is wider than the prose column, and one unwrapped
    // span would clip at its edge.
    let mut lines: Vec<Line<'static>> = wrap(screen.tagline, w)
        .into_iter()
        .map(|l| {
            Line::from(Span::styled(
                l,
                Style::default()
                    .fg(colors.heading)
                    .add_modifier(Modifier::BOLD),
            ))
        })
        .collect();
    lines.push(Line::from(""));
    for para in &screen.paragraphs {
        for l in wrap(para, w) {
            lines.push(Line::from(Span::styled(
                l,
                Style::default().fg(colors.body),
            )));
        }
        lines.push(Line::from(""));
    }

    for (i, step) in screen.steps.iter().enumerate() {
        // Carried by the core step rather than derived from the index, so
        // both surfaces number the steps the same.
        let number = step.number.to_string();
        let indent = number.chars().count() + 3;
        let mut title_lines = wrap(step.title, w.saturating_sub(indent));
        if title_lines.is_empty() {
            title_lines.push(String::new());
        }
        for (row, title) in title_lines.into_iter().enumerate() {
            let start = if row == 0 {
                let mut start = colors.filled_pill(&number);
                start.push(Span::raw(" "));
                start
            } else {
                vec![Span::raw(" ".repeat(indent))]
            };
            lines.push(Line::from(
                start
                    .into_iter()
                    .chain(std::iter::once(Span::styled(
                        title,
                        Style::default()
                            .fg(colors.heading)
                            .add_modifier(Modifier::BOLD),
                    )))
                    .collect::<Vec<_>>(),
            ));
        }
        for l in wrap(step.detail, w.saturating_sub(5)) {
            lines.push(Line::from(vec![
                Span::raw("     "),
                Span::styled(l, Style::default().fg(colors.detail)),
            ]));
        }
        if i + 1 < screen.steps.len() {
            lines.push(Line::from(""));
        }
    }
    lines
}

/// The label above the release's feature titles.
pub(crate) const IN_THIS_RELEASE: &str = "In this release";

/// The what's-new screen's body: the headline, the intro paragraphs, then the
/// feature titles under the release label.
pub(crate) fn whats_new_lines(
    notes: &ReleaseNotes,
    width: u16,
    colors: &FirstLoadColors,
) -> Vec<Line<'static>> {
    let w = usize::from(width.saturating_sub(1));
    let mut lines = Vec::new();
    if !notes.headline.trim().is_empty() {
        // Wrapped like the welcome tagline: a release headline is authored for a
        // web page and outruns the prose column.
        for l in wrap(&notes.headline, w) {
            lines.push(Line::from(Span::styled(
                l,
                Style::default()
                    .fg(colors.heading)
                    .add_modifier(Modifier::BOLD),
            )));
        }
        lines.push(Line::from(""));
    }

    // `has_renderable_body`, not an empty `lines`: a lone headline leaves the
    // pane blank, which is the shape an appended release section produces.
    if !notes.has_renderable_body() {
        for l in wrap(dux_core::release_notes::NO_NOTES_EXPLANATION, w) {
            lines.push(Line::from(Span::styled(
                l,
                Style::default().fg(colors.body),
            )));
        }
        return lines;
    }

    for para in &notes.paragraphs {
        for l in wrap(para, w) {
            lines.push(Line::from(Span::styled(
                l,
                Style::default().fg(colors.body),
            )));
        }
        lines.push(Line::from(""));
    }

    if !notes.sections.is_empty() {
        lines.push(Line::from(Span::styled(
            IN_THIS_RELEASE.to_string(),
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        )));
        for section in &notes.sections {
            let avail = w.saturating_sub(4);
            for (i, l) in wrap(section, avail).into_iter().enumerate() {
                let prefix = if i == 0 { "  \u{2013} " } else { "    " };
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(colors.detail)),
                    Span::styled(l, Style::default().fg(colors.body)),
                ]));
            }
        }
    }

    lines
}

/// The body lines for whichever screen is showing, wrapped to `width`.
pub(crate) fn content_lines(
    prompt: &FirstLoadPrompt,
    width: u16,
    colors: &FirstLoadColors,
) -> Vec<Line<'static>> {
    match &prompt.screen {
        FirstLoadScreen::Welcome(screen) => welcome_lines(screen, width, colors),
        FirstLoadScreen::WhatsNew(notes) => whats_new_lines(notes, width, colors),
    }
}

/// Where each of the two pill buttons sits inside `row`, so the renderer and the
/// mouse hit-test share one geometry.
pub(crate) fn button_rects(row: Rect, labels: [&str; 2]) -> [Rect; 2] {
    let primary_w = u16::try_from(labels[0].chars().count() + 2).unwrap_or(u16::MAX);
    let secondary_w = u16::try_from(labels[1].chars().count() + 2).unwrap_or(u16::MAX);
    let primary = Rect {
        x: row.x,
        y: row.y,
        width: primary_w.min(row.width),
        height: 1,
    };
    let secondary_x = row.x.saturating_add(primary_w).saturating_add(2);
    let secondary_width = if secondary_x >= row.x + row.width {
        0
    } else {
        secondary_w.min(row.x + row.width - secondary_x)
    };
    let secondary = Rect {
        x: secondary_x.min(row.x + row.width),
        y: row.y,
        width: secondary_width,
        height: 1,
    };
    [primary, secondary]
}

/// The button row: two pills, the focused one taking the accent fill, plus the
/// footer address right-aligned and dimmed when it fits. The address's own rect
/// comes back with the line: it is a link the mouse can press, and only the row
/// knows where it landed.
pub(crate) fn button_row(
    labels: [&str; 2],
    focus: FirstLoadButton,
    link: Option<&str>,
    row: Rect,
    colors: &FirstLoadColors,
) -> (Line<'static>, Option<Rect>) {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, label) in labels.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        if i == focus.index() {
            spans.extend(colors.filled_pill(label));
        } else {
            spans.push(Span::styled(
                format!(" {label} "),
                Style::default().fg(colors.detail),
            ));
        }
    }
    let link_rect = link.and_then(|link| {
        let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
        let link_len = link.chars().count();
        if used + 2 + link_len > usize::from(row.width) {
            return None;
        }
        let pad = usize::from(row.width) - used - link_len;
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            link.to_string(),
            Style::default().fg(colors.dim),
        ));
        let width = u16::try_from(link_len).unwrap_or(u16::MAX).min(row.width);
        Some(Rect {
            x: row.x.saturating_add(row.width - width),
            y: row.y,
            width,
            height: 1,
        })
    });
    (Line::from(spans), link_rect)
}

/// Rows the modal spends on chrome: the border ring, the blank at the content
/// pane's end, the button rule, a blank row above and below the button row, and
/// breathing space.
const CHROME_ROWS: u16 = 8;

/// Rows the body wants, and what sets the modal's height: the duck floors it but
/// must not decide it, or both screens open already scrolled.
const MIN_BODY_ROWS: u16 = 24;

/// Where the modal sits: one function so the renderer and any test agree, and the
/// height is the taller of the body target and the duck.
pub(crate) fn modal_area(area: Rect) -> Rect {
    let duck_rows = u16::try_from(DUCK.len()).unwrap_or(u16::MAX);
    let height = duck_rows.max(MIN_BODY_ROWS).saturating_add(CHROME_ROWS);
    centered_rect_exact(MODAL_COLS, height, area)
}

/// What the renderer measured, handed back so the caller can record the mouse
/// geometry and the scroll extent without the renderer needing `&mut App`.
pub(crate) struct FirstLoadRender {
    pub(crate) primary_button: Rect,
    pub(crate) secondary_button: Rect,
    /// The footer address, when it is drawn: the one click target that is not a
    /// button, because pressing it leaves the screen open.
    pub(crate) footer_link: Option<Rect>,
    /// Visible height of the content pane, in rows.
    pub(crate) content_height: u16,
    /// Total content lines at the rendered width.
    pub(crate) content_lines: u16,
}

/// Paint the shared modal. A free function so the caller keeps its `&self.prompt`
/// borrow while writing the geometry back; `close_key` is the resolved close label.
pub(crate) fn render_modal(
    frame: &mut Frame<'_>,
    area: Rect,
    prompt: &FirstLoadPrompt,
    theme: &Theme,
    close_key: &str,
) -> FirstLoadRender {
    let colors = FirstLoadColors::from_theme(theme);

    // Only the title takes the accent: coloring the border too would make it the
    // same hue as the duck and flatten the composition.
    let hint = modal_hint_line(
        theme,
        &[Hint::key(close_key, "close").pinned()],
        area.width.saturating_sub(2),
    );
    let block = Block::default()
        .title(Line::from(Span::styled(
            prompt.title(),
            Style::default()
                .fg(colors.accent)
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(hint)
        .borders(Borders::ALL)
        .border_set(border::ROUNDED)
        .border_style(Style::default().fg(theme.overlay_border))
        .style(Style::default().bg(theme.overlay_bg));
    let inner = block.inner(area);
    block.render(area, frame.buffer_mut());

    let right = if shows_art(inner.width) {
        let [art_col, rule_col, right] = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(ART_WIDTH + ART_PADDING),
                Constraint::Length(RULE_COLS),
                Constraint::Min(MIN_PROSE_COLS),
            ])
            .areas(inner);

        let duck_rows = u16::try_from(DUCK.len()).unwrap_or(u16::MAX);
        let top = art_col.height.saturating_sub(duck_rows) / 2;
        let art: Vec<Line<'_>> = std::iter::repeat_n(Line::from(""), usize::from(top))
            .chain(DUCK.iter().map(|row| {
                Line::from(Span::styled(
                    format!(" {row}"),
                    Style::default().fg(colors.accent),
                ))
            }))
            .collect();
        Paragraph::new(art).render(art_col, frame.buffer_mut());

        let rule: Vec<Line<'_>> = (0..rule_col.height)
            .map(|_| Line::from(Span::styled(" │ ", Style::default().fg(colors.rule))))
            .collect();
        Paragraph::new(rule).render(rule_col, frame.buffer_mut());
        right
    } else {
        inner
    };

    let [content, sep, _, buttons, _] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(right);

    let lines = content_lines(prompt, content.width, &colors);
    let total = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    // The shared scroll view: the content pane plus the one-cell indicator in
    // the modal's border column.
    render_scroll_view(
        frame,
        area,
        content,
        lines,
        usize::from(prompt.scroll),
        theme,
    );

    Paragraph::new(Line::from(Span::styled(
        "─".repeat(usize::from(sep.width)),
        Style::default().fg(colors.rule),
    )))
    .render(sep, frame.buffer_mut());

    let labels = prompt.buttons();
    let address = prompt.footer_link();
    let (line, footer_link) =
        button_row(labels, prompt.focus, address.as_deref(), buttons, &colors);
    Paragraph::new(line).render(buttons, frame.buffer_mut());

    let [primary_button, secondary_button] = button_rects(buttons, labels);
    #[cfg(test)]
    {
        super::components::button::record_drawn(primary_button);
        super::components::button::record_drawn(secondary_button);
    }
    FirstLoadRender {
        primary_button,
        secondary_button,
        footer_link,
        content_height: content.height,
        content_lines: total,
    }
}

/// Why a release-notes fetch was started. The two paths differ in how a failure
/// is surfaced and in whether the result feeds the startup gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotesFetchPurpose {
    /// The startup gate asked for the notes; a failure is silent, and
    /// `after_fetch` decides whether the notes get another chance.
    Automatic,
    /// The user ran the `show-release-notes` palette command; a failure is
    /// reported because they asked.
    Explicit,
}

/// What a release-notes worker hands back to the UI thread: the payload, since
/// the keyed status rides the channel as a [`WorkerEvent::StatusOpCompleted`].
pub(crate) struct NotesFetched {
    /// The notes, or the formatted failure (already rendered to a string so
    /// nothing non-`Send` crosses the channel).
    pub(crate) result: Result<ReleaseNotes, String>,
    /// The gate outcome, classified by core (`release_notes::outcome_of`) so the
    /// definitive 404 and a transient failure stay distinguishable.
    pub(crate) outcome: dux_core::first_load::NotesOutcome,
    pub(crate) purpose: NotesFetchPurpose,
}

/// The keyed busy→final status for one release-notes fetch; the waiting flag is
/// read inside the worker at failure time, so it sees a request that arrived late.
fn notes_status_op(
    purpose: NotesFetchPurpose,
    explicit_waiting: Arc<AtomicBool>,
) -> dux_core::engine::StatusOp<ReleaseNotes, dux_core::release_notes::FetchError> {
    dux_core::engine::status_op("Fetching the dux release notes from GitHub...")
        .on_success(|_: &ReleaseNotes| {
            // The modal is the visible result, so no second message.
            dux_core::engine::Final::clear()
        })
        // An unsolicited check fails quietly, or a toast would fire at every launch
        // with no network; a fetch the user asked for fails loudly.
        .on_failure(
            move |err: &dux_core::release_notes::FetchError| match purpose {
                NotesFetchPurpose::Automatic
                    if !explicit_waiting.load(std::sync::atomic::Ordering::SeqCst) =>
                {
                    dux_core::engine::Final::clear()
                }
                // Explicit, or an automatic fetch the user escalated: they asked.
                _ => dux_core::engine::Final::error(format!(
                    "Could not load the dux release notes: {err}. Check your network and try the \
                     show-release-notes command again."
                )),
            },
        )
}

impl App {
    /// Record the running version as seen; a failure is logged rather than
    /// surfaced, since the only cost is one more screen on a later launch.
    pub(crate) fn mark_first_load_version_seen(&mut self) {
        let version = dux_core::display_version();
        if let Err(err) = self.engine.session_store.set_last_seen_version(version) {
            logger::warn(&format!(
                "failed to record dux version {version} as seen: {err:#}"
            ));
        }
    }

    /// The gate's startup half, on a cold boot only: the caller gates on
    /// [`SessionRestore`], so a web-server→TUI flip never re-shows either screen.
    pub(crate) fn begin_first_load(&mut self) {
        let last_seen = match self.engine.session_store.last_seen_version() {
            Ok(v) => v,
            Err(err) => {
                // Treat an unreadable row as "unknown" rather than failing the
                // boot; the cost is at most one extra screen.
                logger::warn(&format!(
                    "failed to read the last-seen dux version: {err:#}"
                ));
                None
            }
        };
        let plan = dux_core::first_load::plan(
            last_seen.as_deref(),
            dux_core::display_version(),
            dux_core::first_load::AutomaticScreens {
                disable_welcome: self.engine.config.ui.disable_automated_welcome_screen,
                disable_release_notes: self.engine.config.ui.disable_release_notes,
            },
        );
        self.apply_first_load_plan(plan);
    }

    /// Act on a computed plan. Split out from [`Self::begin_first_load`] so the
    /// stamp timing is testable without a store read.
    pub(crate) fn apply_first_load_plan(&mut self, plan: dux_core::first_load::FirstLoadPlan) {
        match plan.screen {
            dux_core::first_load::FirstLoad::Welcome => {
                // The welcome needs no network: show it now. It stamps on
                // dismissal, per the core contract.
                let screen =
                    dux_core::welcome_screen::welcome_screen(&self.engine.paths.config_path);
                self.prompt = PromptState::FirstLoad(FirstLoadPrompt::welcome(
                    screen,
                    if plan.mark_seen {
                        SeenNote::Write
                    } else {
                        SeenNote::Skip
                    },
                ));
            }
            dux_core::first_load::FirstLoad::WhatsNew => {
                // The notes block, so they are fetched on a worker; the plan is
                // held until the result lands and `after_fetch` folds it in.
                self.pending_first_load = Some(plan);
                self.spawn_release_notes_fetch(NotesFetchPurpose::Automatic);
            }
            dux_core::first_load::FirstLoad::Nothing => {
                // No screen to dismiss, so there is nothing to wait for.
                if plan.mark_seen {
                    self.mark_first_load_version_seen();
                }
            }
        }
    }

    /// Start the blocking release-notes fetch on a background worker, with a
    /// keyed busy status that the worker's own final replaces.
    pub(crate) fn spawn_release_notes_fetch(&mut self, purpose: NotesFetchPurpose) {
        let root = self.engine.paths.root.clone();
        let version = dux_core::display_version().to_string();
        let api_base = self.release_notes_api_base;
        let worker_tx = self.engine.worker_tx.clone();
        let (tx, rx) = mpsc::channel();
        self.notes_fetch_rx = Some(rx);
        // A fresh flag per fetch, so a request awaited on an earlier fetch can
        // never escalate this one; an explicit fetch starts already escalated.
        let explicit_waiting = Arc::new(AtomicBool::new(purpose == NotesFetchPurpose::Explicit));
        self.notes_fetch_explicit_request = Arc::clone(&explicit_waiting);

        let op = notes_status_op(purpose, Arc::clone(&explicit_waiting));
        let pending = self.engine.begin_status_op(&op);
        self.notes_fetch_key.clone_from(&pending.key);

        thread::spawn(move || {
            let result =
                dux_core::release_notes::load_release_notes_from(api_base, &root, &version);
            let outcome = dux_core::release_notes::outcome_of(&result);
            if let Err(err) = &result {
                // Info, not warn, for a definitive `NoSuchRelease`: a dev, local, or
                // CI-tagged build simply has no published release.
                let line = format!("release-notes fetch failed: {err}");
                if err.is_definitive() {
                    logger::info(&line);
                } else {
                    logger::warn(&line);
                }
            }
            let resolved = op.resolve(&result);
            let _ = worker_tx.send(WorkerEvent::StatusOpCompleted { resolved });
            let _ = tx.send(NotesFetched {
                result: result.map_err(|err| err.to_string()),
                outcome,
                purpose,
            });
        });

        self.apply_reaction(dux_core::engine::EventReaction::Status(pending));
    }

    /// Fold a finished release-notes fetch into the UI. Called from
    /// `drain_events` each tick.
    pub(crate) fn drain_notes_fetch(&mut self) {
        // Re-offer a fetch that landed while another modal held the prompt slot.
        self.offer_deferred_first_load();
        let Some(rx) = self.notes_fetch_rx.as_ref() else {
            return;
        };
        let fetched = match rx.try_recv() {
            Ok(fetched) => fetched,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                // The worker is the only sender, so a worker that died leaves
                // the receiver disconnected with nothing to fold in; its busy
                // would wait for a final that can never come.
                self.notes_fetch_rx = None;
                if let Some(key) = self.notes_fetch_key.take() {
                    self.status.clear(&key, None);
                }
                self.set_error(
                    "The release notes fetch stopped before it answered. Run show-release-notes \
                     to fetch them again.",
                );
                return;
            }
        };
        self.notes_fetch_rx = None;
        self.notes_fetch_key = None;
        self.mark_frame_dirty();
        self.apply_notes_fetch(fetched);
    }

    /// Re-offer a first-load screen whose notes landed while another modal was
    /// open; it never refetches, since the notes and the plan were both kept.
    pub(crate) fn offer_deferred_first_load(&mut self) {
        if !matches!(self.prompt, PromptState::None) || self.deferred_first_load_notes.is_none() {
            return;
        }
        let Some(notes) = self.deferred_first_load_notes.take() else {
            return;
        };
        let Some(plan) = self.pending_first_load.take() else {
            // The plan was consumed elsewhere (a reload, or a screen the user
            // opened by hand), so there is nothing left to offer.
            return;
        };
        // The notes are in hand, which is exactly `NotesOutcome::Fetched`; folding
        // it through core keeps the stamp decision in one place.
        let plan =
            dux_core::first_load::after_fetch(plan, dux_core::first_load::NotesOutcome::Fetched);
        self.prompt = PromptState::FirstLoad(FirstLoadPrompt::whats_new(
            *notes,
            if plan.mark_seen {
                SeenNote::Write
            } else {
                SeenNote::Skip
            },
        ));
        self.mark_frame_dirty();
    }

    /// The pure-ish half of [`Self::drain_notes_fetch`], so the fold is testable
    /// without a worker thread.
    pub(crate) fn apply_notes_fetch(&mut self, fetched: NotesFetched) {
        // An explicit request that arrived while this automatic fetch ran
        // escalates it: the user asked, so the result and its failure are theirs.
        let purpose = if self
            .notes_fetch_explicit_request
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            NotesFetchPurpose::Explicit
        } else {
            fetched.purpose
        };
        match purpose {
            NotesFetchPurpose::Automatic => {
                // A modal the user opened during the fetch owns the single
                // `PromptState` slot, so park the notes and stamp nothing here.
                if !matches!(self.prompt, PromptState::None)
                    && self.pending_first_load.is_some()
                    && fetched.result.is_ok()
                {
                    if let Ok(notes) = fetched.result {
                        self.deferred_first_load_notes = Some(Box::new(notes));
                    }
                    return;
                }
                let plan = self.pending_first_load.take();
                let Some(plan) = plan else {
                    // The plan was consumed elsewhere (a reload, or a screen the
                    // user opened by hand). Nothing left to decide.
                    return;
                };
                let plan = dux_core::first_load::after_fetch(plan, fetched.outcome);
                match (plan.screen, fetched.result) {
                    (dux_core::first_load::FirstLoad::WhatsNew, Ok(notes)) => {
                        self.prompt = PromptState::FirstLoad(FirstLoadPrompt::whats_new(
                            notes,
                            if plan.mark_seen {
                                SeenNote::Write
                            } else {
                                SeenNote::Skip
                            },
                        ));
                    }
                    _ => {
                        // No screen: stamp when the plan says to (a definitive 404)
                        // and leave the version unmarked on a transient failure.
                        if plan.mark_seen {
                            self.mark_first_load_version_seen();
                        }
                    }
                }
            }
            NotesFetchPurpose::Explicit => {
                // An explicitly opened screen never stamps: the user asked to look,
                // which must not consume a pending upgrade's notes.
                if let Ok(notes) = fetched.result {
                    self.prompt =
                        PromptState::FirstLoad(FirstLoadPrompt::whats_new(notes, SeenNote::Skip));
                }
            }
        }
    }

    /// The `show-welcome-screen` palette command, which works even when
    /// `disable_automated_welcome_screen` is set: the flag suppresses only the automatic screen.
    pub(crate) fn show_welcome_screen_command(&mut self) {
        let screen = dux_core::welcome_screen::welcome_screen(&self.engine.paths.config_path);
        self.prompt = PromptState::FirstLoad(FirstLoadPrompt::welcome(screen, SeenNote::Skip));
    }

    /// The `show-release-notes` palette command, which works even when
    /// `disable_release_notes` is set and may fetch, because the user asked for it.
    pub(crate) fn show_release_notes_command(&mut self) {
        if self.notes_fetch_rx.is_some() {
            // The running fetch may be automatic, whose failure branch is silent;
            // the flag is shared with its worker, so a transient failure reports.
            self.notes_fetch_explicit_request
                .store(true, std::sync::atomic::Ordering::SeqCst);
            self.set_info(
                "Already loading the dux release notes from GitHub. They will open when they arrive.",
            );
            return;
        }
        self.spawn_release_notes_fetch(NotesFetchPurpose::Explicit);
    }

    /// Dismiss the first-load modal, stamping the running version as seen when the
    /// screen asks for it.
    pub(crate) fn dismiss_first_load_prompt(&mut self) {
        if let PromptState::FirstLoad(prompt) =
            std::mem::replace(&mut self.prompt, PromptState::None)
            && prompt.mark_seen
        {
            self.mark_first_load_version_seen();
        }
    }

    /// Activate the focused button. Always returns false; the signature matches the
    /// other `resolve_*` button handlers so the mouse press machinery can call it.
    pub(crate) fn activate_first_load_button(&mut self) -> bool {
        let PromptState::FirstLoad(prompt) = &self.prompt else {
            return false;
        };
        let action = button_action(prompt);
        // Which screen is closing decides what the dismissal says, and it has to
        // be read before the dismissal clears the state.
        let welcome = matches!(prompt.screen, FirstLoadScreen::Welcome(_));
        // Dismiss first: `PromptState` holds one modal at a time, and the stamp
        // must land before the state is overwritten.
        self.dismiss_first_load_prompt();
        match action {
            FirstLoadAction::AddProject => {
                self.open_project_browser();
            }
            FirstLoadAction::OpenUrl(url) => {
                let success =
                    dux_core::status_text!["Opened ", n(&url), " in your default browser."];
                self.open_url_in_browser(url, success);
            }
            FirstLoadAction::Dismiss => {
                if welcome {
                    self.set_info(
                        "Closed the welcome screen. Run show-welcome-screen to see it again.",
                    );
                } else {
                    self.set_info(
                        "Closed the release notes. Run show-release-notes to reopen them.",
                    );
                }
            }
        }
        false
    }

    /// Open the welcome screen's address in the browser, leaving the screen open:
    /// the address is not a button that leaves, so the person can still add a
    /// project or close it afterwards.
    pub(crate) fn activate_first_load_link(&mut self) -> bool {
        let PromptState::FirstLoad(prompt) = &self.prompt else {
            return false;
        };
        let Some(url) = prompt.footer_link() else {
            return false;
        };
        let success = dux_core::status_text!["Opened ", n(&url), " in your default browser."];
        self.open_url_in_browser(url, success);
        false
    }

    /// Scroll the modal's content by `delta` lines, clamped to the last rendered
    /// content extent.
    pub(crate) fn scroll_first_load(&mut self, delta: i32) {
        let max = self
            .last_first_load_lines
            .saturating_sub(self.last_first_load_height.max(1));
        if let PromptState::FirstLoad(prompt) = &mut self.prompt {
            let next = if delta >= 0 {
                prompt
                    .scroll
                    .saturating_add(u32_to_u16_wrapping(delta.unsigned_abs()))
            } else {
                prompt
                    .scroll
                    .saturating_sub(u32_to_u16_wrapping(delta.unsigned_abs()))
            };
            prompt.scroll = next.min(max);
        }
    }

    /// The height of one content page, for the page-scroll keys.
    pub(crate) fn first_load_page(&self) -> i32 {
        i32::from(self.last_first_load_height.max(1))
    }

    pub(super) fn handle_first_load_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::FirstLoad(_)) {
            return None;
        }
        match self.bindings.lookup(&key, BindingScope::Dialog) {
            Some(Action::CloseOverlay) => {
                self.close_top_overlay();
                return Some(false);
            }
            Some(Action::Confirm) => return Some(self.activate_first_load_button()),
            Some(Action::ToggleSelection) => {
                if let PromptState::FirstLoad(prompt) = &mut self.prompt {
                    prompt.focus = prompt.focus.toggled();
                }
                return Some(false);
            }
            _ => {}
        }
        if key.code == KeyCode::Char(' ') {
            return Some(self.activate_first_load_button());
        }
        if self.bindings.lookup(&key, BindingScope::Global) == Some(Action::Quit) {
            if key.modifiers.is_empty() {
                self.close_top_overlay();
                return Some(false);
            }
            self.dismiss_first_load_prompt();
            return Some(self.begin_quit());
        }
        if let Some(action) = self.bindings.lookup(&key, BindingScope::Help) {
            let page = self.first_load_page();
            match action {
                Action::MoveDown => self.scroll_first_load(1),
                Action::MoveUp => self.scroll_first_load(-1),
                Action::ScrollPageDown => self.scroll_first_load(page),
                Action::ScrollPageUp => self.scroll_first_load(-page),
                Action::ScrollToBottom => self.scroll_first_load(i32::from(u16::MAX)),
                Action::ScrollToTop => self.scroll_first_load(-i32::from(u16::MAX)),
                _ => {}
            }
        }
        Some(false)
    }

    pub(super) fn handle_first_load_prompt_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if !matches!(self.prompt, PromptState::FirstLoad(_)) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                self.scroll_first_load(wheel_lines::<i32>());
                Some(false)
            }
            MouseEventKind::ScrollUp => {
                self.scroll_first_load(-wheel_lines::<i32>());
                Some(false)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::OverlayMouseLayout;
    use crate::app::components::{MARKER_GLYPHS, scroll_marker_rect};
    use crate::app::test_support::{default_bindings, mouse, test_app};
    use crate::app::text_input::TextInput;
    use crate::keybindings::Action;
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use dux_core::first_load::{FirstLoad, FirstLoadPlan, NotesOutcome};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use std::path::PathBuf;
    use std::sync::atomic::Ordering;

    fn sample_notes() -> ReleaseNotes {
        ReleaseNotes {
            version: "v0.7.0".to_string(),
            headline: "Quieter plumbing, louder failures".to_string(),
            paragraphs: vec!["A tune-up release with fewer surprises.".to_string()],
            sections: vec![
                "Environment config for agents and terminals".to_string(),
                "A website exists now".to_string(),
            ],
            html_url: "https://github.com/patrickdappollonio/dux/releases/tag/v0.7.0".to_string(),
        }
    }

    fn sample_welcome() -> WelcomeScreen {
        dux_core::welcome_screen::welcome_screen(&PathBuf::from(
            "/home/ada/.config/dux/config.toml",
        ))
    }

    fn colors() -> FirstLoadColors {
        FirstLoadColors::from_theme(&Theme::default_dark())
    }

    /// Terminal size for tests that need the content to OVERFLOW its pane.
    ///
    /// `MIN_BODY_ROWS` deliberately makes the modal tall enough that the welcome
    /// fits without scrolling on a roomy terminal, so a scroll test cannot rely
    /// on the default fixture overflowing at 120x40 any more; it has to squeeze
    /// the terminal so the modal clamps and the content genuinely runs off.
    const OVERFLOW_TERM: (u16, u16) = (120, 18);

    fn render_prompt_to_string(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect()
    }

    // ── layout thresholds ────────────────────────────────────────────────

    #[test]
    fn the_modal_starts_wide_and_drops_the_duck_only_when_prose_would_be_squeezed() {
        // The width is chosen from the reading measure, so assert the PROPERTY
        // that motivates it rather than only the magic number: with the duck and
        // divider spending their fixed columns, the prose column must land in the
        // 60-70 character band where prose reads comfortably.
        let prose_cols = MODAL_COLS - 2 - (ART_WIDTH + ART_PADDING + RULE_COLS) - 1;
        assert!(
            (60..=70).contains(&prose_cols),
            "prose column is {prose_cols}, outside the comfortable 60-70 measure"
        );
        assert!(shows_art(MODAL_COLS - 2), "the target width keeps the duck");
        assert!(shows_art(68), "33 art + 2 pad + 3 rule + 30 prose");
        assert!(!shows_art(67), "one column short and the prose wins");
        assert!(!shows_art(40));
        assert!(!shows_art(0));
    }

    #[test]
    fn the_body_sets_the_height_and_the_duck_only_floors_it() {
        let duck_rows = u16::try_from(DUCK.len()).unwrap_or(u16::MAX);
        assert!(
            MIN_BODY_ROWS > duck_rows,
            "the body target must exceed the duck, or the duck is back to \
             setting the height and both screens open scrolled again"
        );

        // On a roomy terminal the modal gets the full target.
        let roomy = modal_area(Rect::new(0, 0, 200, 60));
        assert_eq!(roomy.height, MIN_BODY_ROWS + CHROME_ROWS);

        // The prose pane is what the extra rows are FOR: body rows are the
        // modal minus the border ring, the button rule, the button row and the
        // blank row on each side of it.
        let prose_rows = roomy.height - 2 - 1 - 1 - 2;
        assert!(
            prose_rows >= duck_rows,
            "prose pane {prose_rows} is shorter than the duck it sits beside"
        );

        // A short terminal clamps instead of overflowing.
        let cramped = modal_area(Rect::new(0, 0, 80, 12));
        assert!(
            cramped.height <= 12,
            "modal is {} rows in a 12-row terminal",
            cramped.height
        );
    }

    #[test]
    fn the_duck_is_the_documented_size() {
        assert_eq!(DUCK.len(), 15);
        for row in DUCK {
            assert_eq!(
                row.chars().count(),
                usize::from(ART_WIDTH),
                "every duck row must be exactly {ART_WIDTH} columns: {row}"
            );
        }
    }

    #[test]
    fn wrap_is_char_safe_on_multibyte_prose() {
        // Box-drawing, CJK, and emoji would panic under byte slicing.
        let lines = wrap("░██ 環境変数 とても長い行 🦆 ░██", 8);
        assert!(lines.iter().all(|l| l.chars().count() <= 8), "{lines:?}");
        assert_eq!(
            lines.concat().replace(' ', "").chars().count(),
            "░██環境変数とても長い行🦆░██".chars().count()
        );
        assert!(wrap("anything", 0).is_empty(), "zero width yields nothing");
    }

    /// The prose is wrapped to the columns it is drawn in, so a line of wide
    /// glyphs never runs past the prose column, where the modal clips it with no
    /// mark and its tail is lost.
    #[test]
    fn wrap_measures_the_columns_a_line_is_drawn_in() {
        use crate::app::components::wrap_lines::display_width;

        let width = 20;
        let lines = wrap("環境変数 とても長い行 🦆🦆🦆 環境変数", width);
        for line in &lines {
            assert!(
                display_width(line) <= width,
                "{line:?} is {} columns wide, past {width}",
                display_width(line)
            );
        }
    }

    /// A run of characters with no space to break at is broken across rows
    /// instead of running past the prose column: CJK and a run of emoji are
    /// each measured in the columns they are drawn in.
    #[test]
    fn a_run_wider_than_the_line_is_broken_across_rows() {
        use crate::app::components::wrap_lines::display_width;

        let width = 20;
        let cjk = "環".repeat(31);
        let lines = wrap(&cjk, width);
        assert!(lines.len() > 1, "the run must be broken: {lines:?}");
        for line in &lines {
            assert!(
                display_width(line) <= width,
                "{line:?} is {} columns wide, past {width}",
                display_width(line)
            );
        }
        assert_eq!(lines.concat(), cjk, "no character is lost or added");

        let ducks = "🦆".repeat(25);
        let lines = wrap(&ducks, 10);
        for line in &lines {
            assert!(
                display_width(line) <= 10,
                "{line:?} is {} columns wide, past 10",
                display_width(line)
            );
        }
        assert_eq!(lines.concat(), ducks);
    }

    // ── buttons ──────────────────────────────────────────────────────────

    #[test]
    fn each_screen_has_exactly_two_buttons_with_the_agreed_labels() {
        assert_eq!(
            FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip).buttons(),
            ["Add a project", "Close"]
        );
        assert_eq!(
            FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip).buttons(),
            ["Open full notes", "Close"]
        );
    }

    #[test]
    fn the_whats_new_title_names_the_version_the_user_is_on() {
        let prompt = FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip);
        assert!(prompt.title().contains("v0.7.0"), "{}", prompt.title());
        // A release payload with no tag falls back to the running build rather
        // than showing a blank version.
        let mut untagged = sample_notes();
        untagged.version = "  ".to_string();
        assert!(
            FirstLoadPrompt::whats_new(untagged, SeenNote::Skip)
                .title()
                .contains(dux_core::display_version())
        );
    }

    #[test]
    fn the_welcome_links_to_the_website_and_the_notes_link_to_their_own_release() {
        assert_eq!(
            FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip).link(),
            dux_core::urls::WEBSITE
        );
        assert_eq!(
            FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip).link(),
            "https://github.com/patrickdappollonio/dux/releases/tag/v0.7.0"
        );
        // A release with no link falls back to the releases index, never "".
        let mut linkless = sample_notes();
        linkless.html_url = String::new();
        assert_eq!(
            FirstLoadPrompt::whats_new(linkless, SeenNote::Skip).link(),
            dux_core::urls::RELEASES
        );
    }

    #[test]
    fn the_focused_button_decides_what_activation_does() {
        let mut welcome = FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip);
        assert_eq!(button_action(&welcome), FirstLoadAction::AddProject);
        welcome.focus = FirstLoadButton::Secondary;
        assert_eq!(
            button_action(&welcome),
            FirstLoadAction::Dismiss,
            "the welcome screen's secondary must LEAVE, exactly as the what's-new \
             screen's does, so the modal always has a visible way out"
        );

        let mut whats_new = FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip);
        assert_eq!(
            button_action(&whats_new),
            FirstLoadAction::OpenUrl(
                "https://github.com/patrickdappollonio/dux/releases/tag/v0.7.0".to_string()
            )
        );
        whats_new.focus = FirstLoadButton::Secondary;
        assert_eq!(button_action(&whats_new), FirstLoadAction::Dismiss);
    }

    #[test]
    fn button_rects_sit_side_by_side_with_a_misclick_safe_gap() {
        let row = Rect::new(4, 9, 50, 1);
        let [primary, secondary] = button_rects(row, ["Add a project", "Close"]);
        assert_eq!(primary.x, 4);
        assert_eq!(primary.width, 15, "\" Add a project \"");
        assert_eq!(secondary.x, 4 + 15 + 2, "two-column gap between targets");
        assert_eq!(secondary.width, 7, "\" Close \"");
        assert!(
            secondary.x > primary.x + primary.width,
            "the two click targets must not touch"
        );
    }

    /// With Nerd Font icons on, the focused button and the step numbers close on
    /// rounded ends in the cells of their pads, so each button's click rect still
    /// runs from end to end; the unfilled button gets none.
    #[test]
    fn with_nerd_icons_filled_buttons_and_step_numbers_have_rounded_ends() {
        let prompt = FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip);
        for (icons, left, right) in [
            (crate::theme::IconSet::Plain, " ", " "),
            (crate::theme::IconSet::Nerd, "\u{E0B6}", "\u{E0B4}"),
        ] {
            let mut theme = Theme::default_dark();
            theme.icons = icons;
            let fill = FirstLoadColors::from_theme(&theme).filled();
            let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
            let mut drawn = None;
            terminal
                .draw(|frame| {
                    let area = modal_area(frame.area());
                    drawn = Some(render_modal(frame, area, &prompt, &theme, "Esc"));
                })
                .expect("render frame");
            let drawn = drawn.expect("the modal is drawn");
            let buf = terminal.backend().buffer();

            let focused = drawn.primary_button;
            let last = focused.x + focused.width - 1;
            assert_eq!(buf[(focused.x, focused.y)].symbol(), left, "{icons:?}");
            assert_eq!(buf[(last, focused.y)].symbol(), right, "{icons:?}");
            for x in [focused.x, last] {
                let cell = &buf[(x, focused.y)];
                if icons == crate::theme::IconSet::Nerd {
                    assert_eq!(Some(cell.fg), fill.bg, "the end is drawn in the fill");
                    assert_eq!(cell.bg, theme.overlay_bg, "on the dialog around it");
                } else {
                    assert_eq!(Some(cell.bg), fill.bg, "the pad is filled");
                }
            }
            let other = drawn.secondary_button;
            assert_eq!(buf[(other.x, other.y)].symbol(), " ", "{icons:?}");
            assert_eq!(
                buf[(other.x + other.width - 1, other.y)].symbol(),
                " ",
                "{icons:?}: a button with no fill has no ends"
            );

            let area = buf.area;
            let numbers: Vec<(u16, u16)> = (area.y..area.y + area.height)
                .flat_map(|y| (area.x + 1..area.x + area.width - 1).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let cell = &buf[(x, y)];
                    Some(cell.bg) == fill.bg && cell.symbol().parse::<u8>().is_ok()
                })
                .collect();
            assert!(!numbers.is_empty(), "{icons:?}: a step number is drawn");
            for (x, y) in numbers {
                assert_eq!(buf[(x - 1, y)].symbol(), left, "{icons:?}");
                assert_eq!(buf[(x + 1, y)].symbol(), right, "{icons:?}");
            }
        }
    }

    #[test]
    fn button_rects_never_run_past_a_narrow_row() {
        let row = Rect::new(0, 0, 10, 1);
        let [primary, secondary] = button_rects(row, ["Open full notes", "Close"]);
        assert!(primary.x + primary.width <= row.x + row.width);
        assert!(secondary.x + secondary.width <= row.x + row.width);
    }

    #[test]
    fn the_welcome_button_row_shows_its_address_only_when_it_fits() {
        let colors = colors();
        let labels = FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip).buttons();
        let row = Rect::new(2, 9, 80, 1);
        let (wide, link) = button_row(
            labels,
            FirstLoadButton::Primary,
            Some("https://x.dev/v1"),
            row,
            &colors,
        );
        let wide_text: String = wide.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(wide_text.contains("https://x.dev/v1"), "{wide_text}");
        // The address's own click target ends at the row's right edge.
        let link = link.expect("the drawn address is a click target");
        assert_eq!(link.height, 1);
        assert_eq!(usize::from(link.width), "https://x.dev/v1".chars().count());
        assert_eq!(link.x + link.width, row.x + row.width);
        assert_eq!(link.y, row.y);

        let narrow_row = Rect { width: 30, ..row };
        let (narrow, link) = button_row(
            labels,
            FirstLoadButton::Primary,
            Some("https://x.dev/v1"),
            narrow_row,
            &colors,
        );
        let narrow_text: String = narrow.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !narrow_text.contains("https://x.dev/v1"),
            "the link must be dropped rather than wrap: {narrow_text}"
        );
        assert!(narrow_text.contains("Add a project"));
        assert_eq!(link, None, "a dropped address is no click target");
    }

    /// The "Open full notes" button is itself the link, and measurement showed the
    /// release URL never fits beside the buttons at common terminal sizes; the
    /// welcome row keeps its address under the fit rule (the test above).
    #[test]
    fn the_whats_new_button_row_renders_no_url_at_any_width() {
        let colors = colors();
        let prompt = FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip);
        assert_eq!(
            prompt.footer_link(),
            None,
            "the what's-new screen must publish no footer address"
        );
        assert_eq!(
            FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip)
                .footer_link()
                .as_deref(),
            Some(dux_core::urls::WEBSITE),
            "the welcome screen's address must stay"
        );
        for width in [10u16, 30, 80, 200, 500] {
            let (row, link) = button_row(
                prompt.buttons(),
                FirstLoadButton::Primary,
                prompt.footer_link().as_deref(),
                Rect::new(0, 0, width, 1),
                &colors,
            );
            let text: String = row.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(
                !text.contains("http"),
                "a URL leaked into the what's-new button row at width {width}: {text}"
            );
            assert_eq!(link, None, "and nothing there is a click target");
        }
    }

    // ── content assembly ─────────────────────────────────────────────────

    #[test]
    fn the_welcome_body_carries_the_tagline_the_prose_and_the_numbered_steps() {
        let screen = sample_welcome();
        let lines = welcome_lines(&screen, 60, &colors());
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("One git worktree per coding agent"), "{text}");
        // This machine's resolved config path, straight from core.
        assert!(text.contains("/home/ada/.config/dux/config.toml"), "{text}");
        for n in ["1", "2", "3"] {
            assert!(text.contains(&format!(" {n} ")), "step {n} missing: {text}");
        }
        for step in screen.steps {
            assert!(text.contains(step.title), "{} missing: {text}", step.title);
        }
    }

    #[test]
    fn the_whats_new_body_carries_the_headline_prose_and_feature_titles() {
        let notes = sample_notes();
        let lines = whats_new_lines(&notes, 60, &colors());
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("Quieter plumbing, louder failures"), "{text}");
        assert!(text.contains(IN_THIS_RELEASE), "{text}");
        for section in &notes.sections {
            assert!(text.contains(section.as_str()), "{section} missing: {text}");
        }
    }

    /// The explanation a release with no readable notes shows wraps to the
    /// prose column like every other paragraph there.
    #[test]
    fn the_no_notes_explanation_wraps_to_the_prose_column() {
        let notes = ReleaseNotes {
            version: "v0.7.1".to_string(),
            ..Default::default()
        };
        let prose_cols = 50u16;
        let lines = whats_new_lines(&notes, prose_cols, &colors());
        let text = words(&lines);
        assert!(
            text.contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "the whole explanation must be drawn: {text:?}"
        );
        for line in &lines {
            let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            assert!(
                width <= usize::from(prose_cols),
                "the explanation runs past its column: {line:?}"
            );
        }
    }

    /// A welcome step's title wraps like its detail, so it never runs past the
    /// right edge of the prose column.
    #[test]
    fn a_welcome_step_title_wraps_to_the_prose_column() {
        static STEPS: &[dux_core::welcome_screen::WelcomeStep] =
            &[dux_core::welcome_screen::WelcomeStep {
                number: 1,
                title: "Point dux at the repository you want it to watch and work in today",
                detail: "Any git repo works.",
            }];
        let welcome = WelcomeScreen {
            tagline: "One worktree per agent.",
            paragraphs: Vec::new(),
            steps: STEPS,
        };
        let prose_cols = 50u16;
        let lines = welcome_lines(&welcome, prose_cols, &colors());
        let text = words(&lines);
        assert!(
            text.contains(STEPS[0].title),
            "the whole title must be drawn: {text:?}"
        );
        for line in &lines {
            let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
            assert!(
                width <= usize::from(prose_cols),
                "a step's title runs past its column: {line:?}"
            );
        }
    }

    #[test]
    fn a_release_with_no_body_still_says_something() {
        let notes = ReleaseNotes {
            version: "v0.7.1".to_string(),
            ..Default::default()
        };
        let lines = whats_new_lines(&notes, 60, &colors());
        assert!(
            !lines.is_empty(),
            "an empty pane is not an acceptable state"
        );
        assert!(
            words(&lines).contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "{:?}",
            flatten(&lines)
        );
    }

    /// REGRESSION. A `lines.is_empty()` guard is FALSE the moment a headline
    /// exists, so a release body that parsed to a headline and nothing else
    /// renders a title above a blank pane with no explanation. That shape is very reachable: GitHub APPENDS
    /// `## What's Changed` and the release workflow APPENDS `## Installation`
    /// after it, so a one-line human headline is all the parser is left with.
    #[test]
    fn a_release_whose_body_is_only_a_headline_still_explains_itself() {
        let notes = ReleaseNotes {
            version: "v0.7.0".to_string(),
            headline: "Quieter plumbing, louder failures".to_string(),
            html_url: "https://example.invalid/v0.7.0".to_string(),
            ..Default::default()
        };
        assert!(
            !notes.has_renderable_body(),
            "the fixture must be the shape under test"
        );
        let text = words(&whats_new_lines(&notes, 60, &colors()));
        assert!(
            text.contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "a blank body with no explanation: {text:?}"
        );
    }

    /// THE SHAPE THE RELEASE PIPELINE ACTUALLY PRODUCES, parsed rather than
    /// hand-built, because the hand-built fixture above cannot catch this one.
    /// `.github/workflows/release.yml` appends a horizontal rule before its
    /// `## Installation` section, so a one-line human note leaves the parser a
    /// headline plus a paragraph of `---`, and the screen rendered a title above a
    /// literal dash-run. Neither surface tested the pipeline's own output shape.
    #[test]
    fn the_body_the_release_pipeline_produces_explains_itself_rather_than_showing_a_rule() {
        let body =
            "## Quieter plumbing, louder failures\n\n---\n\n## Installation\n\nbrew install dux\n";
        let notes = ReleaseNotes {
            version: "v0.7.0".to_string(),
            html_url: "https://example.invalid/v0.7.0".to_string(),
            ..from_parsed(dux_core::release_notes::parse_release_body(body))
        };
        let text = words(&whats_new_lines(&notes, 60, &colors()));
        assert!(
            text.contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "the appended rule was rendered as if it were notes: {text:?}"
        );
        assert!(
            !text.contains("---"),
            "a horizontal rule is not a body: {text:?}"
        );
    }

    /// Fills the parsed fields of a `ReleaseNotes`, so a test can start from a
    /// real release BODY rather than from fields it made up.
    fn from_parsed(parsed: dux_core::release_notes::ParsedBody) -> ReleaseNotes {
        ReleaseNotes {
            headline: parsed.headline,
            paragraphs: parsed.paragraphs,
            sections: parsed.sections,
            ..Default::default()
        }
    }

    /// A release body that parsed to one EMPTY section (a `### **__**` heading
    /// collapses to `""` once inline markup is stripped) rendered the "In this
    /// release" label above a single blank bullet. That is an empty screen with
    /// extra steps, so it takes the explanation path too.
    #[test]
    fn a_release_whose_only_section_is_blank_explains_itself_rather_than_showing_a_bullet() {
        let notes = ReleaseNotes {
            version: "v0.7.0".to_string(),
            sections: vec![String::new()],
            ..Default::default()
        };
        let text = words(&whats_new_lines(&notes, 60, &colors()));
        assert!(
            text.contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "{text:?}"
        );
        assert!(
            !text.contains(IN_THIS_RELEASE),
            "a label over nothing is worse than no label: {text:?}"
        );
    }

    #[test]
    fn a_release_with_real_notes_never_shows_the_no_notes_explanation() {
        let text = words(&whats_new_lines(&sample_notes(), 60, &colors()));
        assert!(
            !text.contains(dux_core::release_notes::NO_NOTES_EXPLANATION),
            "{text:?}"
        );
    }

    /// The lines' words, joined across the rows they wrap onto.
    fn words(lines: &[Line<'static>]) -> String {
        flatten(lines)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn flatten(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Long prose must wrap, not clip. At the 90-column target the prose column
    /// is only ~50 wide, so an unwrapped 72-character tagline or release
    /// headline would be cut off mid-word.
    ///
    /// This asserts the END of each string survives, which is the part clipping
    /// eats, and that no produced line overflows the column it was given.
    #[test]
    fn long_prose_wraps_instead_of_being_clipped_at_the_column_edge() {
        let colors = colors();
        let prose_cols = 50u16;

        let welcome = sample_welcome();
        assert!(
            welcome.tagline.chars().count() > usize::from(prose_cols),
            "only meaningful while the tagline overflows the column"
        );
        let lines = welcome_lines(&welcome, prose_cols, &colors);
        let flat: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<Vec<_>>()
            .join(" ");
        let tail = welcome
            .tagline
            .rsplit_once(' ')
            .map(|(_, last)| last)
            .expect("tagline has spaces");
        assert!(
            flat.contains(tail),
            "the tagline was clipped before its final word {tail:?}: {flat}"
        );

        // A long release headline must survive the same way.
        let notes = sample_notes();
        let notes_lines = whats_new_lines(&notes, prose_cols, &colors);
        for group in [&lines, &notes_lines] {
            for line in group {
                let width: usize = line.spans.iter().map(|s| s.content.chars().count()).sum();
                assert!(
                    width <= usize::from(prose_cols),
                    "line is wider than its column and would be clipped: {line:?}"
                );
            }
        }
    }

    #[test]
    fn every_screen_renders_at_every_width_without_panicking() {
        let colors = colors();
        for w in [1u16, 4, 12, 20, 34, 60, 120] {
            assert!(
                !welcome_lines(&sample_welcome(), w, &colors).is_empty(),
                "{w}"
            );
            assert!(
                !whats_new_lines(&sample_notes(), w, &colors).is_empty(),
                "{w}"
            );
        }
    }

    // ── colors ───────────────────────────────────────────────────────────

    #[test]
    fn the_duck_takes_the_themes_leading_color_and_never_the_warning_amber() {
        let theme = Theme::default_dark();
        let colors = FirstLoadColors::from_theme(&theme);
        assert_eq!(
            colors.accent, theme.title_focused,
            "the duck must derive from accent.primary"
        );
        assert_ne!(
            colors.accent, theme.session_detached,
            "session_detached carries the WARNING semantic; the duck must not use it"
        );
        // The border stays the ordinary overlay border, not the accent, so the
        // composition does not flatten into one hue.
        assert_eq!(colors.rule, theme.overlay_border);
    }

    // ── render ───────────────────────────────────────────────────────────

    #[test]
    fn the_welcome_modal_paints_the_duck_both_buttons_and_the_prose() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));
        let rendered = render_prompt_to_string(&mut app, 120, 40);
        assert!(rendered.contains("Welcome to dux"), "title missing");
        assert!(rendered.contains('⣿'), "the duck must be painted");
        assert!(rendered.contains('│'), "the ruled divider must be painted");
        assert!(rendered.contains("Add a project"), "primary button missing");
        assert!(rendered.contains("Close"), "secondary button missing");
        assert!(
            rendered.contains("One git worktree per coding agent"),
            "the tagline must be painted"
        );
    }

    #[test]
    fn the_whats_new_modal_paints_its_headline_features_and_buttons() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Write));
        let rendered = render_prompt_to_string(&mut app, 120, 40);
        assert!(
            rendered.contains("What's new in dux v0.7.0"),
            "title missing"
        );
        assert!(rendered.contains('⣿'), "the duck must be painted");
        assert!(rendered.contains("Quieter plumbing"), "headline missing");
        assert!(rendered.contains(IN_THIS_RELEASE), "release label missing");
        assert!(
            rendered.contains("Open full notes"),
            "primary button missing"
        );
        assert!(rendered.contains("Close"), "secondary button missing");
        assert!(
            !rendered.contains("https://"),
            "the button is the link; the release URL must not render as text"
        );
    }

    #[test]
    fn the_welcome_secondary_button_leaves_the_screen() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip));
        if let PromptState::FirstLoad(prompt) = &mut app.prompt {
            prompt.focus = FirstLoadButton::Secondary;
        }
        assert!(!app.activate_first_load_button(), "closing must not quit");
        assert!(
            matches!(app.prompt, PromptState::None),
            "the welcome screen's Close button must dismiss the modal"
        );
    }

    #[test]
    fn both_screens_say_how_to_leave_on_the_frame() {
        let bindings = default_bindings();
        let close_key = bindings.label_for(Action::CloseOverlay);
        assert!(!close_key.is_empty(), "the close binding must have a label");

        for prompt in [
            FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Skip),
            FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Skip),
        ] {
            let mut app = test_app(default_bindings());
            app.prompt = PromptState::FirstLoad(prompt);
            let rendered = render_prompt_to_string(&mut app, 120, 40);
            assert!(
                rendered.contains(&format!("<{close_key}> close")),
                "the frame must carry the resolved close hint: {close_key}"
            );
        }
    }

    #[test]
    fn a_narrow_terminal_drops_the_duck_instead_of_squeezing_the_prose() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));
        // 60 columns of terminal leaves under 68 columns of inner width.
        let rendered = render_prompt_to_string(&mut app, 60, 30);
        assert!(
            !rendered.contains('⣿'),
            "the duck must be dropped, not squeezed alongside a ribbon of text"
        );
        assert!(
            rendered.contains("Add a project"),
            "the buttons must survive the narrow path"
        );
        assert!(
            rendered.contains("One git worktree per coding agent"),
            "the prose takes the full width instead"
        );
    }

    #[test]
    fn rendering_records_the_button_geometry_for_the_mouse() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));
        let _ = render_prompt_to_string(&mut app, 120, 40);
        match app.overlay_layout.active {
            OverlayMouseLayout::FirstLoad {
                primary_button,
                secondary_button,
                link,
            } => {
                assert!(primary_button.width > 0 && primary_button.height == 1);
                assert!(secondary_button.width > 0);
                assert!(secondary_button.x > primary_button.x + primary_button.width);
                let link = link.expect("the welcome screen's address is a click target");
                assert!(
                    link.x > secondary_button.x + secondary_button.width,
                    "the address is a target of its own, clear of the pills"
                );
            }
            other => panic!("expected the first-load overlay layout, got {other:?}"),
        }
    }

    #[test]
    fn rendering_records_the_scroll_extent_so_keys_can_clamp() {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));
        let _ = render_prompt_to_string(&mut app, 120, 40);
        assert!(app.last_first_load_height > 0);
        assert!(app.last_first_load_lines > 0);
    }

    // ── the gate's stamp timing ──────────────────────────────────────────

    #[test]
    fn a_shown_screen_stamps_only_on_dismissal() {
        let mut app = test_app(default_bindings());
        app.apply_first_load_plan(FirstLoadPlan {
            screen: FirstLoad::Welcome,
            mark_seen: true,
        });
        assert!(
            matches!(app.prompt, PromptState::FirstLoad(_)),
            "the welcome must be on screen"
        );
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "a screen on the display must NOT have stamped yet"
        );

        app.dismiss_first_load_prompt();
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version()),
            "dismissal is what stamps"
        );
    }

    #[test]
    fn a_config_suppressed_plan_stamps_immediately() {
        let mut app = test_app(default_bindings());
        // What `plan(None, v, disable_welcome = true, _)` returns: nothing to
        // show, but keep the state moving forward.
        app.apply_first_load_plan(FirstLoadPlan {
            screen: FirstLoad::Nothing,
            mark_seen: true,
        });
        assert!(matches!(app.prompt, PromptState::None), "no screen");
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version()),
            "there is no screen to dismiss, so there is nothing to wait for"
        );
    }

    #[test]
    fn a_nothing_to_do_plan_writes_nothing() {
        let mut app = test_app(default_bindings());
        app.apply_first_load_plan(FirstLoadPlan {
            screen: FirstLoad::Nothing,
            mark_seen: false,
        });
        assert_eq!(app.engine.session_store.last_seen_version().unwrap(), None);
    }

    #[test]
    fn an_explicitly_opened_screen_never_stamps() {
        let mut app = test_app(default_bindings());
        app.show_welcome_screen_command();
        app.dismiss_first_load_prompt();
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "an explicit look must not consume a pending upgrade's notes"
        );
    }

    #[test]
    fn a_transient_fetch_failure_shows_nothing_and_leaves_the_version_unmarked() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.apply_notes_fetch(NotesFetched {
            result: Err("connection refused".to_string()),
            outcome: NotesOutcome::TemporarilyUnavailable,
            purpose: NotesFetchPurpose::Automatic,
        });
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "marking seen here would hide this version's notes forever"
        );
    }

    #[test]
    fn a_definitive_404_shows_nothing_but_stamps_immediately() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.apply_notes_fetch(NotesFetched {
            result: Err("no such release".to_string()),
            outcome: NotesOutcome::NoSuchRelease,
            purpose: NotesFetchPurpose::Automatic,
        });
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version()),
            "a definitive answer must not be re-asked every launch"
        );
    }

    #[test]
    fn a_successful_automatic_fetch_shows_the_screen_and_defers_the_stamp() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.apply_notes_fetch(NotesFetched {
            result: Ok(sample_notes()),
            outcome: NotesOutcome::Fetched,
            purpose: NotesFetchPurpose::Automatic,
        });
        assert!(matches!(app.prompt, PromptState::FirstLoad(_)));
        assert_eq!(app.engine.session_store.last_seen_version().unwrap(), None);
        app.dismiss_first_load_prompt();
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version())
        );
    }

    // ── a late fetch must not clobber a modal the user opened ────────────

    /// The palette, with a half-typed command in it: the shape of the
    /// in-progress input a late fetch would otherwise throw away. `PromptState`
    /// is a single slot, so writing the what's-new screen into it destroys this.
    fn half_typed_palette() -> PromptState {
        let mut input = TextInput::new();
        input.insert_char('n');
        input.insert_char('e');
        input.insert_char('w');
        PromptState::Command { input, selected: 0 }
    }

    fn palette_text(prompt: &PromptState) -> Option<String> {
        match prompt {
            PromptState::Command { input, .. } => Some(input.text.clone()),
            _ => None,
        }
    }

    #[test]
    fn a_late_fetch_never_replaces_a_modal_the_user_opened() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.prompt = half_typed_palette();

        app.apply_notes_fetch(NotesFetched {
            result: Ok(sample_notes()),
            outcome: NotesOutcome::Fetched,
            purpose: NotesFetchPurpose::Automatic,
        });

        assert_eq!(
            palette_text(&app.prompt).as_deref(),
            Some("new"),
            "the user's in-progress modal must survive the fetch landing"
        );
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "nothing was shown, so nothing may be stamped"
        );
        assert!(
            app.pending_first_load.is_some(),
            "the plan must stay pending so the screen can still be offered"
        );
        assert!(
            app.deferred_first_load_notes.is_some(),
            "the fetched notes must be stashed so no refetch is needed"
        );
    }

    #[test]
    fn a_deferred_screen_is_offered_once_the_users_modal_closes() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.prompt = half_typed_palette();
        app.apply_notes_fetch(NotesFetched {
            result: Ok(sample_notes()),
            outcome: NotesOutcome::Fetched,
            purpose: NotesFetchPurpose::Automatic,
        });

        // A later tick with the modal still open changes nothing.
        app.drain_notes_fetch();
        assert!(palette_text(&app.prompt).is_some(), "still the palette");

        // The user closes their modal; the next tick offers the screen.
        app.prompt = PromptState::None;
        app.drain_notes_fetch();
        assert!(
            matches!(app.prompt, PromptState::FirstLoad(_)),
            "the deferred screen must be offered on a later tick, got {:?}",
            app.prompt
        );
        assert!(
            app.deferred_first_load_notes.is_none() && app.pending_first_load.is_none(),
            "the deferred state is consumed once the screen is on screen"
        );
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "the stamp still waits for the dismissal"
        );

        app.dismiss_first_load_prompt();
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version()),
            "the stamp lands only on dismissal"
        );
    }

    // ── an explicit request must fail loudly ─────────────────────────────

    #[test]
    fn an_explicit_request_escalates_an_in_flight_automatic_fetch() {
        // The in-flight fetch's failure closure was built for the AUTOMATIC path,
        // which is silent. A user who asks while it is running must still be told
        // when it fails: the escalation flag is shared with the running thread.
        let flag = Arc::new(AtomicBool::new(false));
        let op = notes_status_op(NotesFetchPurpose::Automatic, Arc::clone(&flag));
        flag.store(true, Ordering::SeqCst);
        let resolved = op.resolve(&Err(dux_core::release_notes::FetchError::Transient(
            anyhow::anyhow!("connection refused"),
        )));
        match resolved.outcome {
            dux_core::engine::Final::Message { tone, text, .. } => {
                assert_eq!(tone, dux_core::statusline::StatusTone::Error);
                assert!(text.contains("connection refused"), "{text}");
            }
            other @ dux_core::engine::Final::Clear => {
                panic!("an escalated failure must surface an error, got {other:?}")
            }
        }
    }

    #[test]
    fn an_unescalated_automatic_failure_stays_silent() {
        let flag = Arc::new(AtomicBool::new(false));
        let op = notes_status_op(NotesFetchPurpose::Automatic, flag);
        let resolved = op.resolve(&Err(dux_core::release_notes::FetchError::Transient(
            anyhow::anyhow!("offline"),
        )));
        assert_eq!(
            resolved.outcome,
            dux_core::engine::Final::clear(),
            "an unsolicited background check must not toast a failure"
        );
    }

    #[test]
    fn the_explicit_command_marks_an_in_flight_fetch_as_awaited() {
        let mut app = test_app(default_bindings());
        // Stand in for a fetch in flight: a channel whose sender is still alive.
        let (tx, rx) = mpsc::channel::<NotesFetched>();
        app.notes_fetch_rx = Some(rx);
        app.show_release_notes_command();
        assert!(
            app.notes_fetch_explicit_request.load(Ordering::SeqCst),
            "the running fetch must learn that someone is now waiting on it"
        );
        drop(tx);
    }

    #[test]
    fn a_fetch_worker_that_dies_lets_the_command_fetch_again_at_once() {
        let mut app = test_app(default_bindings());
        // The real start puts the fetch's keyed busy on the line.
        app.spawn_release_notes_fetch(NotesFetchPurpose::Explicit);
        assert!(
            app.status
                .message()
                .contains("Fetching the dux release notes"),
            "the fetch is on the line before the worker dies, got {:?}",
            app.status.message()
        );
        assert_eq!(
            app.engine.live_status_keys.len(),
            1,
            "the fetch's key is the one operation registered"
        );
        // The worker owns the only sender, so a panic inside it drops the
        // sender and leaves the receiver disconnected with nothing to read.
        let (tx, rx) = mpsc::channel::<NotesFetched>();
        app.notes_fetch_rx = Some(rx);
        drop(tx);

        app.drain_notes_fetch();
        assert!(
            app.notes_fetch_rx.is_none(),
            "a fetch that can no longer answer must not stay in flight"
        );
        let message = app.status.message();
        assert!(
            message.contains("stopped") && message.contains("show-release-notes"),
            "the line must say the fetch stopped and what to run, got {message:?}"
        );
        assert!(
            !message.contains("Fetching the dux release notes"),
            "the fetch's busy must leave the line with it, got {message:?}"
        );
        assert_eq!(
            app.engine.live_status_keys.len(),
            0,
            "no keyed busy is left live to bring the spinner back"
        );
        // The spinner must not be queued behind the sentence, ready to take the
        // line again once the sentence goes.
        let queued = app.status.snapshot();
        assert!(
            !queued
                .iter()
                .any(|s| s.message.contains("Fetching the dux release notes")),
            "the spinner never comes back after the sentence, got {queued:?}"
        );

        app.show_release_notes_command();
        assert!(
            app.notes_fetch_rx.is_some(),
            "a later run must start a new fetch rather than answer 'Already loading...'"
        );
    }

    #[test]
    fn an_escalated_automatic_fetch_takes_the_explicit_path() {
        let mut app = test_app(default_bindings());
        app.pending_first_load = Some(FirstLoadPlan {
            screen: FirstLoad::WhatsNew,
            mark_seen: true,
        });
        app.notes_fetch_explicit_request
            .store(true, Ordering::SeqCst);
        app.apply_notes_fetch(NotesFetched {
            result: Ok(sample_notes()),
            outcome: NotesOutcome::Fetched,
            purpose: NotesFetchPurpose::Automatic,
        });
        assert!(matches!(app.prompt, PromptState::FirstLoad(_)));
        app.dismiss_first_load_prompt();
        assert_eq!(
            app.engine.session_store.last_seen_version().unwrap(),
            None,
            "an explicit look must not consume a pending upgrade's notes"
        );
    }

    // ── the scroll marker lives in chrome, never on content ──────────────

    #[test]
    fn the_scroll_marker_never_occupies_a_cell_content_could_use() {
        // The marker sits in the modal's right BORDER column, which is chrome by
        // construction, so no content cell can ever collide with it: the prose is
        // wrapped to the content width, which `wrap` keeps by breaking an
        // over-long word at grapheme boundaries.
        for (aw, ah) in [(90u16, 21u16), (68, 21), (60, 21), (30, 12), (8, 6)] {
            let area = Rect::new(3, 2, aw, ah);
            // The two shapes the renderer actually produces: the prose column to
            // the right of the art + divider (wide path), and the full inner width
            // (narrow path, duck dropped). Both are inside the border ring, which
            // is what makes the border column safe.
            let inner_w = aw.saturating_sub(2);
            let art_cols = ART_WIDTH + ART_PADDING + RULE_COLS;
            let candidates = [
                Rect::new(
                    area.x + 1 + art_cols.min(inner_w),
                    area.y + 1,
                    inner_w.saturating_sub(art_cols),
                    ah.saturating_sub(4),
                ),
                Rect::new(area.x + 1, area.y + 1, inner_w, ah.saturating_sub(4)),
            ];
            for content in candidates {
                let marker = scroll_marker_rect(area, content);
                assert!(
                    marker.x >= content.x + content.width,
                    "marker at x={} is inside the content pane {content:?}",
                    marker.x
                );
                assert!(
                    marker.x < area.x + area.width,
                    "marker at x={} escaped the modal {area:?}",
                    marker.x
                );
            }
        }
    }

    /// A notes screen with more prose than fits draws its marker in the modal's
    /// right border column: never inside the prose, and never left out.
    #[test]
    fn the_overflowing_notes_screen_draws_its_marker_in_the_right_border_column() {
        let mut app = test_app(default_bindings());
        let notes = ReleaseNotes {
            version: "v0.7.0".to_string(),
            headline: "Quieter plumbing, louder failures".to_string(),
            paragraphs: (0..40)
                .map(|n| format!("Paragraph {n} is ordinary prose that wraps inside the column."))
                .collect(),
            sections: vec!["A section title".to_string()],
            html_url: "https://github.com/patrickdappollonio/dux/releases/tag/v0.7.0".to_string(),
        };
        app.prompt = PromptState::FirstLoad(FirstLoadPrompt::whats_new(notes, SeenNote::Skip));

        let mut terminal =
            Terminal::new(TestBackend::new(OVERFLOW_TERM.0, OVERFLOW_TERM.1)).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let buf = terminal.backend().buffer();

        let marks: Vec<(u16, u16)> = (0..buf.area.height)
            .flat_map(|y| (0..buf.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| MARKER_GLYPHS.contains(&buf[(*x, *y)].symbol()))
            .collect();
        assert_eq!(
            marks.len(),
            1,
            "an overflowing notes screen draws exactly one marker: {marks:?}"
        );
        let (x, y) = marks[0];

        // The modal's right border column is the one at the modal's own right
        // edge: the left border and the rule between the duck and the prose are
        // both drawn as `│` on this row, so only the edge tells them apart.
        let modal = modal_area(buf.area);
        assert_eq!(
            x,
            modal.x + modal.width - 1,
            "the marker at ({x},{y}) is not in the modal's right border column"
        );

        // The modal's right border column runs through the marker's own row: the
        // border cell above and below it is where the marker must sit.
        assert!(
            y > 0 && y + 1 < buf.area.height,
            "the marker's row {y} has no border cell beside it"
        );
        assert_eq!(
            buf[(x, y - 1)].symbol(),
            "│",
            "the marker at ({x},{y}) is not in the modal's right border column"
        );
        assert_eq!(
            buf[(x, y + 1)].symbol(),
            "│",
            "the marker at ({x},{y}) is not in the modal's right border column"
        );
    }

    // ── keys and mouse ───────────────────────────────────────────────────

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn focus_of(app: &App) -> FirstLoadButton {
        match &app.prompt {
            PromptState::FirstLoad(prompt) => prompt.focus,
            other => panic!("expected the first-load modal, got {other:?}"),
        }
    }

    fn scroll_of(app: &App) -> u16 {
        match &app.prompt {
            PromptState::FirstLoad(prompt) => prompt.scroll,
            other => panic!("expected the first-load modal, got {other:?}"),
        }
    }

    fn app_with_welcome() -> App {
        let mut app = test_app(default_bindings());
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));
        app
    }

    #[test]
    fn q_dismisses_the_screen_rather_than_jumping_to_the_bottom_of_it() {
        // Deliberately UNLIKE the help overlay, where `q` is scroll-to-bottom.
        // This is the first screen a brand-new user ever sees, and `q` is the most
        // likely "get me out of this" keypress.
        let mut app = app_with_welcome();
        let _ = render_prompt_to_string(&mut app, 120, 40);
        app.handle_key(key(KeyCode::Char('q'))).expect("q");
        assert!(
            matches!(app.prompt, PromptState::None),
            "q must dismiss the modal, got {:?}",
            app.prompt
        );
        // It dismisses through the same path as Esc, so it stamps identically.
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version())
        );
    }

    #[test]
    fn ctrl_c_still_quits_dux_and_is_not_treated_as_a_dismissal() {
        // `Ctrl-c` is a PROCESS-level convention, not a UI gesture. Swallowing the
        // first press to close a modal reads as dux refusing to exit; only the
        // modifier-free quit binding dismisses.
        let mut app = app_with_welcome();
        let quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
            .expect("ctrl-c");
        assert!(
            quit,
            "Ctrl-c must ask the run loop to exit, not be consumed as a dismissal"
        );

        // Contrast, so the test pins the DIFFERENCE and not just Ctrl-c's return:
        // the modifier-free binding dismisses and does NOT quit.
        let mut app = app_with_welcome();
        let quit = app
            .handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE))
            .expect("q");
        assert!(!quit, "q must not quit dux");
        assert!(matches!(app.prompt, PromptState::None), "q dismisses");
    }

    #[test]
    fn end_still_scrolls_to_the_bottom_so_nothing_is_lost() {
        let mut app = app_with_welcome();
        let _ = render_prompt_to_string(&mut app, OVERFLOW_TERM.0, OVERFLOW_TERM.1);
        let max = app
            .last_first_load_lines
            .saturating_sub(app.last_first_load_height.max(1));
        assert!(max > 0);
        app.handle_key(key(KeyCode::End)).expect("end");
        assert!(
            matches!(app.prompt, PromptState::FirstLoad(_)),
            "End must not dismiss"
        );
        assert_eq!(scroll_of(&app), max);
    }

    #[test]
    fn esc_closes_the_screen_and_stamps_it() {
        let mut app = app_with_welcome();
        app.handle_key(key(KeyCode::Esc)).expect("handle esc");
        assert!(matches!(app.prompt, PromptState::None), "Esc must dismiss");
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version())
        );
    }

    #[test]
    fn tab_and_the_arrow_keys_move_between_the_two_buttons() {
        let mut app = app_with_welcome();
        assert_eq!(focus_of(&app), FirstLoadButton::Primary);
        for code in [
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Right,
            KeyCode::Left,
            KeyCode::Char('l'),
            KeyCode::Char('h'),
        ] {
            let before = focus_of(&app);
            app.handle_key(key(code)).expect("handle focus key");
            assert_ne!(
                focus_of(&app),
                before,
                "{code:?} should move focus between the two buttons"
            );
        }
    }

    #[test]
    fn space_activates_the_focused_button() {
        // The primary on the welcome screen opens the project browser, replacing
        // this modal rather than stacking on it.
        let mut app = app_with_welcome();
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(
            matches!(app.prompt, PromptState::BrowseProjects { .. }),
            "Space on \"Add a project\" must open the project browser, got {:?}",
            app.prompt
        );
        // ...and it dismissed the screen on the way, so the version is stamped.
        assert_eq!(
            app.engine
                .session_store
                .last_seen_version()
                .unwrap()
                .as_deref(),
            Some(dux_core::display_version())
        );
    }

    #[test]
    fn space_on_the_secondary_button_of_the_whats_new_screen_just_closes_it() {
        let mut app = test_app(default_bindings());
        let mut prompt = FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Write);
        prompt.focus = FirstLoadButton::Secondary;
        app.prompt = PromptState::FirstLoad(prompt);
        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// Activating the link says it opened the address, and the address is a chip.
    #[test]
    fn the_opened_link_draws_the_address_as_a_chip() {
        let mut app = test_app(default_bindings());
        let notes = sample_notes();
        let url = dux_core::release_notes::notes_url(Some(&notes));
        let (tx, rx) = std::sync::mpsc::channel();
        app.url_opener = std::sync::Arc::new(move |url: &str| {
            let _ = tx.send(url.to_string());
            Ok(())
        });
        app.prompt = PromptState::FirstLoad(FirstLoadPrompt::whats_new(notes, SeenNote::Write));

        app.handle_key(key(KeyCode::Char(' '))).expect("space");
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("the opener is asked for the link"),
            url
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.status.text().starts_with("Opened ") {
            assert!(
                std::time::Instant::now() < deadline,
                "the open never answered; status: {}",
                app.status.text()
            );
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (_, _, opened) = app
            .status
            .most_recent_tui_status()
            .expect("the opened sentence is on the line");
        let names: Vec<String> = opened
            .prose()
            .unwrap_or_else(|| panic!("flattened status {:?}", opened.message()))
            .segments()
            .iter()
            .filter_map(|segment| match segment {
                dux_core::prose::ProseSegment::Name { name, .. } => Some(name.clone()),
                dux_core::prose::ProseSegment::Text(_) => None,
            })
            .collect();
        assert!(names.contains(&url), "the address is a chip in {names:?}");
    }

    #[test]
    fn enter_activates_the_focused_button_exactly_like_space() {
        let mut app = app_with_welcome();
        app.handle_key(key(KeyCode::Enter)).expect("enter");
        assert!(matches!(app.prompt, PromptState::BrowseProjects { .. }));
    }

    #[test]
    fn the_scroll_keys_scroll_the_content_and_clamp_to_the_rendered_extent() {
        let mut app = app_with_welcome();
        // The extent is a render output, so render once to establish it.
        let _ = render_prompt_to_string(&mut app, OVERFLOW_TERM.0, OVERFLOW_TERM.1);
        let max = app
            .last_first_load_lines
            .saturating_sub(app.last_first_load_height.max(1));
        assert!(max > 0, "the welcome copy must overflow a 40-row terminal");

        assert_eq!(scroll_of(&app), 0);
        app.handle_key(key(KeyCode::Down)).expect("down");
        assert_eq!(scroll_of(&app), 1, "Down scrolls one line");
        app.handle_key(key(KeyCode::Char('j'))).expect("j");
        assert_eq!(scroll_of(&app), 2, "j scrolls one line");
        app.handle_key(key(KeyCode::Char('k'))).expect("k");
        assert_eq!(scroll_of(&app), 1);
        app.handle_key(key(KeyCode::Up)).expect("up");
        assert_eq!(scroll_of(&app), 0);
        app.handle_key(key(KeyCode::Up)).expect("up at the top");
        assert_eq!(scroll_of(&app), 0, "scrolling up at the top is a no-op");

        // Page keys always initiate scrolling, and nothing can run past the end.
        app.handle_key(key(KeyCode::PageDown)).expect("pagedown");
        assert!(scroll_of(&app) > 0 && scroll_of(&app) <= max);
        app.handle_key(key(KeyCode::End)).expect("end");
        assert_eq!(scroll_of(&app), max, "End lands on the last page");
        app.handle_key(key(KeyCode::Down)).expect("down at the end");
        assert_eq!(scroll_of(&app), max, "the scroll is clamped");
        app.handle_key(key(KeyCode::Home)).expect("home");
        assert_eq!(scroll_of(&app), 0);
    }

    #[test]
    fn the_wheel_scrolls_the_content() {
        let mut app = app_with_welcome();
        let _ = render_prompt_to_string(&mut app, OVERFLOW_TERM.0, OVERFLOW_TERM.1);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
        assert!(scroll_of(&app) > 0, "the wheel must scroll the prose");
    }

    #[test]
    fn clicking_a_pill_focuses_it_and_activates_it() {
        let mut app = test_app(default_bindings());
        // The what's-new screen's secondary button is a plain dismiss, which makes
        // the assertion about the click alone rather than about a browser launch.
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::whats_new(sample_notes(), SeenNote::Write));
        let _ = render_prompt_to_string(&mut app, 120, 40);
        let OverlayMouseLayout::FirstLoad {
            secondary_button, ..
        } = app.overlay_layout.active
        else {
            panic!("expected the first-load overlay layout");
        };
        let cx = secondary_button.x + secondary_button.width / 2;
        let cy = secondary_button.y;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: cx,
            row: cy,
            modifiers: KeyModifiers::NONE,
        });
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            column: cx,
            row: cy,
            modifiers: KeyModifiers::NONE,
        });
        assert!(
            matches!(app.prompt, PromptState::None),
            "a click on Close must dismiss the modal, got {:?}",
            app.prompt
        );
    }

    /// The address beside the welcome screen's buttons is a link: a click opens
    /// the site in the browser and says so, and the screen stays open so the
    /// person can still add a project or close it.
    #[test]
    fn a_click_on_the_welcome_address_opens_the_site_and_keeps_the_screen() {
        let mut app = test_app(default_bindings());
        let (tx, rx) = std::sync::mpsc::channel();
        app.url_opener = std::sync::Arc::new(move |url: &str| {
            let _ = tx.send(url.to_string());
            Ok(())
        });
        app.prompt =
            PromptState::FirstLoad(FirstLoadPrompt::welcome(sample_welcome(), SeenNote::Write));

        let backend = TestBackend::new(120, 40);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| app.render(frame))
            .expect("render frame");
        let buf = terminal.backend().buffer();
        let url = dux_core::urls::WEBSITE;
        let row_text = |row: u16| -> String {
            (0..buf.area.width)
                .map(|x| buf[(x, row)].symbol())
                .collect()
        };
        let row = (0..buf.area.height)
            .find(|y| row_text(*y).contains(url))
            .expect("the welcome screen draws its address");
        let text = row_text(row);
        let byte = text.find(url).expect("the address is on the row");
        let column = u16::try_from(text[..byte].chars().count()).expect("a column fits");

        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            app.handle_mouse(MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            });
        }

        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(10))
                .expect("the opener is asked for the site"),
            url
        );
        assert!(
            matches!(app.prompt, PromptState::FirstLoad(_)),
            "the welcome screen stays open, got {:?}",
            app.prompt
        );
        let sentence = format!("Opened {url} in your default browser.");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.status.text() != sentence {
            assert!(
                std::time::Instant::now() < deadline,
                "the open never answered; status: {}",
                app.status.text()
            );
            app.drain_events();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn an_explicit_fetch_failure_opens_no_screen() {
        let mut app = test_app(default_bindings());
        app.apply_notes_fetch(NotesFetched {
            result: Err("offline".to_string()),
            outcome: NotesOutcome::TemporarilyUnavailable,
            purpose: NotesFetchPurpose::Explicit,
        });
        assert!(matches!(app.prompt, PromptState::None));
        assert_eq!(app.engine.session_store.last_seen_version().unwrap(), None);
    }

    #[test]
    fn first_load_wheel_scrolls_content_without_changing_button_focus() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::FirstLoad(FirstLoadPrompt::welcome(
            dux_core::welcome_screen::welcome_screen(&app.engine.paths.config_path),
            crate::app::first_load::SeenNote::Skip,
        ));
        app.last_first_load_lines = 20;
        app.last_first_load_height = 5;

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 20, 8));

        let PromptState::FirstLoad(prompt) = &app.prompt else {
            panic!("expected first-load prompt");
        };
        assert_eq!(prompt.scroll, wheel_lines::<u16>());
        assert_eq!(prompt.focus, FirstLoadButton::Primary);

        app.handle_mouse(mouse(MouseEventKind::ScrollUp, 20, 8));
        let PromptState::FirstLoad(prompt) = &app.prompt else {
            panic!("expected first-load prompt");
        };
        assert_eq!(prompt.scroll, 0);
        assert_eq!(prompt.focus, FirstLoadButton::Primary);
    }
}
