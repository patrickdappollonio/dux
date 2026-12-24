use crate::numeric::f32_to_u8_saturating;
use std::path::Path;

use anyhow::{Context, Result};
use opaline::{OpalineColor, Theme as OpalineTheme};
use ratatui::prelude::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::config::DuxPaths;
use dux_core::serve_log::LogTone;
use dux_core::theme::DEFAULT_THEME_NAME;
pub(crate) use dux_core::theme::{ThemeListing, discover_available};

/// The spinner's frames, three braille dots chasing round a cell, in order. Every
/// spinner the terminal UI draws takes its frame from here, the status line's too.
pub(crate) const SPINNER_FRAMES: &[char] = &['⡆', '⠇', '⠋', '⠙', '⠸', '⢰', '⣠', '⣄'];
/// Wall-clock milliseconds each spinner frame stays on screen.
pub(crate) const SPINNER_FRAME_MS: u128 = 80;

/// The channels a color can be blended in, or `None` for a color with no
/// defined RGB, such as a 256-color index or `Reset`.
fn blendable_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Rgb(r, g, b) => Some((r, g, b)),
        Color::Black => Some((0, 0, 0)),
        Color::White => Some((255, 255, 255)),
        Color::Red => Some((255, 0, 0)),
        Color::Green => Some((0, 255, 0)),
        Color::Yellow => Some((255, 255, 0)),
        Color::Blue => Some((0, 0, 255)),
        Color::Magenta => Some((255, 0, 255)),
        Color::Cyan => Some((0, 255, 255)),
        Color::DarkGray => Some((128, 128, 128)),
        _ => None,
    }
}

/// How far the unfocused part of a split fades toward its pane's background; a
/// terminal cell has no opacity, so this blend is the fade.
pub(crate) const UNFOCUSED_PART_FADE: f32 = 0.2;

/// A PTY cell color as the unfocused part of a split draws it: greyed, then
/// blended [`UNFOCUSED_PART_FADE`] toward `pane_bg`; `None` for `Reset`.
pub(crate) fn unfocused_part_color(color: Color, pane_bg: Color) -> Option<Color> {
    let (r, g, b) = cell_rgb(color)?;
    let luma = f32_to_u8_saturating(
        (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)).round(),
    );
    let grey = Color::Rgb(luma, luma, luma);
    Some(match blendable_rgb(pane_bg) {
        Some(bg) => blend_over(
            grey,
            Color::Rgb(bg.0, bg.1, bg.2),
            1.0 - UNFOCUSED_PART_FADE,
        ),
        None => grey,
    })
}

/// The channels behind any color a PTY cell can carry, or `None` for `Reset`.
fn cell_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Indexed(index) => Some(xterm256_rgb(index)),
        Color::Gray => Some((192, 192, 192)),
        Color::LightRed => Some((255, 85, 85)),
        Color::LightGreen => Some((85, 255, 85)),
        Color::LightYellow => Some((255, 255, 85)),
        Color::LightBlue => Some((85, 85, 255)),
        Color::LightMagenta => Some((255, 85, 255)),
        Color::LightCyan => Some((85, 255, 255)),
        other => blendable_rgb(other),
    }
}

/// A xterm-256 palette index as (R, G, B).
fn xterm256_rgb(index: u8) -> (u8, u8, u8) {
    #[rustfmt::skip]
    const BASIC: [(u8, u8, u8); 16] = [
        (0, 0, 0),       (128, 0, 0),     (0, 128, 0),     (128, 128, 0),
        (0, 0, 128),     (128, 0, 128),   (0, 128, 128),   (192, 192, 192),
        (128, 128, 128), (255, 0, 0),     (0, 255, 0),     (255, 255, 0),
        (0, 0, 255),     (255, 0, 255),   (0, 255, 255),   (255, 255, 255),
    ];
    match index {
        0..=15 => BASIC[usize::from(index)],
        16..=231 => {
            let value = index - 16;
            let level = |step: u8| if step == 0 { 0 } else { 55 + 40 * step };
            (level(value / 36), level((value % 36) / 6), level(value % 6))
        }
        232..=255 => {
            let level = 8 + 10 * (index - 232);
            (level, level, level)
        }
    }
}

/// The working word's shade at `step`: full `working` at the top of the pulse,
/// blended toward `muted` below it; a color with no RGB behind it rests as is.
pub(crate) fn working_word_color(working: Color, muted: Color, step: usize) -> Color {
    let blend = dux_core::working_cue::mute_blend(step);
    if blend <= f32::EPSILON {
        return working;
    }
    let (Some((wr, wg, wb)), Some((mr, mg, mb))) = (blendable_rgb(working), blendable_rgb(muted))
    else {
        return working;
    };
    let mix = |a: u8, b: u8| {
        f32_to_u8_saturating((f32::from(a) + (f32::from(b) - f32::from(a)) * blend).round())
    };
    Color::Rgb(mix(wr, mr), mix(wg, mg), mix(wb, mb))
}

/// The one solid round dot dux paints, reused by name so the glyph cannot
/// drift between call sites.
pub(crate) const DOT_GLYPH: &str = "●";

/// The glyph on an agent or terminal row while the user types into its PTY: a
/// slim left-half block that reads as a caret.
pub(crate) const TYPING_GLYPH: &str = "▍";

/// The glyph on a terminal row or a tab pill a person closed whose program has
/// not exited yet: a dotted circle, the fading step after the detached `◎`.
pub(crate) const CLOSING_GLYPH: &str = "◌";

/// The terminal UI's icon set: every icon with a Nerd Font counterpart, in one
/// place; `PLAIN` is the default and `NERD` the opt-in add-on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Glyphs {
    /// Ahead of the project name on a managed agent row's second line.
    pub project: &'static str,
    /// The standalone identity mark, worn by every row whose subject lives in
    /// the user's own folder rather than a dux-managed working copy.
    pub standalone: &'static str,
    /// The "owned by" mark on a session- or project-owned terminal row.
    pub owned_by: &'static str,
    /// The pull-request mark: the sidebar badge and the PR banner.
    pub pull_request: &'static str,
    /// A warning: a missing project path, a removed project, a missing
    /// working copy, an unavailable `gh`.
    pub warning: &'static str,
    /// A success check: the provider already in effect, a working `gh`.
    pub check: &'static str,
    /// A disclosure control that is closed (the Inactive divider, a folder in
    /// the Changes tree, a resource-monitor row with a breakdown).
    pub collapsed: &'static str,
    /// The same disclosure control, open.
    pub expanded: &'static str,
    /// The resource monitor's row disclosure, closed. A heavier shape than
    /// `collapsed` in the plain set, because it heads a table row.
    pub monitor_collapsed: &'static str,
    /// The resource monitor's row disclosure, open.
    pub monitor_expanded: &'static str,
    /// The header's serving chip.
    pub serving: &'static str,
    /// The header's running-terminals chip.
    pub terminals: &'static str,
    /// The pin on the agent's first tab: the tab that starts and resumes the
    /// agent.
    pub pin: &'static str,
    /// The blinking mark of an agent or a tab that needs the person, drawn in
    /// the attention color.
    pub attention: &'static str,
    /// The blinking mark of an agent or a tab whose turn failed, drawn in the
    /// error color.
    pub failed: &'static str,
    /// The status line's mark ahead of a message that informs.
    pub status_info: &'static str,
    /// The status line's mark ahead of a warning.
    pub status_warning: &'static str,
    /// The status line's mark ahead of an error.
    pub status_error: &'static str,
    /// A radio choice that is selected.
    pub radio_selected: &'static str,
    /// A radio choice that is not selected.
    pub radio_unselected: &'static str,
    /// The cell before a checkbox's mark.
    pub checkbox_open: &'static str,
    /// A checkbox's mark while ticked.
    pub checkbox_checked: &'static str,
    /// A checkbox's mark while not ticked.
    pub checkbox_unchecked: &'static str,
    /// The cell after a checkbox's mark.
    pub checkbox_close: &'static str,
    /// The server screen's marker of a line that informs.
    pub log_info: &'static str,
    /// The server screen's marker of a line about something that went right.
    pub log_ok: &'static str,
    /// The server screen's marker of a warning line.
    pub log_warn: &'static str,
    /// The server screen's marker of an error line.
    pub log_error: &'static str,
}

/// Which glyph set the terminal UI draws its icons from (`[ui] nerd_font_icons`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSet {
    /// The Nerd Fonts add-on.
    Nerd,
    /// The default set, which needs no special font.
    Plain,
}
impl IconSet {
    /// The set `[ui] nerd_font_icons` selects: the one place the option's value
    /// becomes a set, for the terminal UI and the server screen alike.
    pub const fn from_ui(ui: &dux_core::config::UiConfig) -> IconSet {
        if ui.nerd_font_icons {
            IconSet::Nerd
        } else {
            IconSet::Plain
        }
    }
}

impl Glyphs {
    /// The default set: plain Unicode a stock terminal font carries.
    pub(crate) const PLAIN: Glyphs = Glyphs {
        // U+203B REFERENCE MARK. The folder emoji (U+1F5C0) it replaced is
        // missing from the stock macOS terminal fonts.
        project: "\u{203B}",
        // U+2737 EIGHT POINTED RECTILINEAR BLACK STAR.
        standalone: "\u{2737}",
        // U+21B3 DOWNWARDS ARROW WITH TIP RIGHTWARDS.
        owned_by: "\u{21B3}",
        // U+2387 ALTERNATIVE KEY SYMBOL: reads as a branch fork and stays one
        // cell, where the letters "PR" would cost two.
        pull_request: "\u{2387}",
        // U+26A0 WARNING SIGN, bare (no emoji variation selector).
        warning: "\u{26A0}",
        // U+2713 CHECK MARK.
        check: "\u{2713}",
        // U+25B8 / U+25BE small right- and down-pointing triangles.
        collapsed: "\u{25B8}",
        expanded: "\u{25BE}",
        // U+25B6 / U+25BC full-size triangles.
        monitor_collapsed: "\u{25B6}",
        monitor_expanded: "\u{25BC}",
        serving: DOT_GLYPH,
        terminals: DOT_GLYPH,
        // U+26B2 NEUTER: a small ring with a stem, which reads as a pin and
        // stays one cell.
        pin: "\u{26B2}",
        // The status dot: its blink and its color say which.
        attention: DOT_GLYPH,
        failed: DOT_GLYPH,
        // One dot for every tone; the color tells them apart.
        status_info: DOT_GLYPH,
        status_warning: DOT_GLYPH,
        status_error: DOT_GLYPH,
        // U+25CB WHITE CIRCLE.
        radio_selected: DOT_GLYPH,
        radio_unselected: "\u{25CB}",
        checkbox_open: "[",
        checkbox_checked: "x",
        checkbox_unchecked: " ",
        checkbox_close: "]",
        // What `dux server` prints, from the one place that decides it.
        log_info: LogTone::Info.glyph(),
        log_ok: LogTone::Ok.glyph(),
        log_warn: LogTone::Warn.glyph(),
        log_error: LogTone::Error.glyph(),
    };

    /// The opt-in Nerd Font set, each codepoint named after its entry in the
    /// official `glyphnames.json`; every one draws the same picture in Nerd
    /// Fonts 2 and 3, and none is in a range one of them lacks.
    pub(crate) const NERD: Glyphs = Glyphs {
        // nf-oct-repo
        project: "\u{F401}",
        // nf-fa-star
        standalone: "\u{F005}",
        // The plain arrow: the owner chose to keep it for this mark.
        owned_by: "\u{21B3}",
        // nf-oct-git_pull_request
        pull_request: "\u{F407}",
        // nf-fa-triangle_exclamation (alias nf-fa-exclamation_triangle)
        warning: "\u{F071}",
        // nf-fa-check
        check: "\u{F00C}",
        // nf-oct-chevron_right / nf-oct-chevron_down
        collapsed: "\u{F460}",
        expanded: "\u{F47C}",
        // nf-oct-triangle_right / nf-oct-triangle_down: heavier than the
        // chevrons, as the plain set's are, because they head a table row.
        monitor_collapsed: "\u{F44A}",
        monitor_expanded: "\u{F44B}",
        // nf-fa-server
        serving: "\u{F233}",
        // nf-oct-terminal
        terminals: "\u{F489}",
        // nf-oct-pin
        pin: "\u{F435}",
        // nf-fa-bell
        attention: "\u{F0F3}",
        // nf-fa-times_circle
        failed: "\u{F057}",
        // nf-fa-info_circle, nf-fa-warning, nf-fa-times_circle
        status_info: "\u{F05A}",
        status_warning: "\u{F071}",
        status_error: "\u{F057}",
        // nf-fa-circle_dot / nf-fa-circle_o
        radio_selected: "\u{F192}",
        radio_unselected: "\u{F10C}",
        // Blanks either side, so an icon a non-Mono font draws wider than its
        // cell spills onto a blank.
        checkbox_open: " ",
        // nf-fa-square_check / nf-fa-square_o
        checkbox_checked: "\u{F14A}",
        checkbox_unchecked: "\u{F096}",
        checkbox_close: " ",
        // nf-fa-arrow_right, nf-fa-check, nf-fa-warning, nf-oct-x
        log_info: "\u{F061}",
        log_ok: "\u{F00C}",
        log_warn: "\u{F071}",
        log_error: "\u{F467}",
    };

    /// The set the live `[ui] nerd_font_icons` value selects.
    pub(crate) fn for_config(icons: IconSet) -> &'static Glyphs {
        if icons == IconSet::Nerd {
            &Self::NERD
        } else {
            &Self::PLAIN
        }
    }

    /// Every glyph in the set, labelled, for tests that must cover them all;
    /// the destructuring makes a new field fail to compile until it is listed here.
    #[cfg(test)]
    pub(crate) fn all(&self) -> [(&'static str, &'static str); 28] {
        let Self {
            project,
            standalone,
            owned_by,
            pull_request,
            warning,
            check,
            collapsed,
            expanded,
            monitor_collapsed,
            monitor_expanded,
            serving,
            terminals,
            pin,
            attention,
            failed,
            status_info,
            status_warning,
            status_error,
            radio_selected,
            radio_unselected,
            checkbox_open,
            checkbox_checked,
            checkbox_unchecked,
            checkbox_close,
            log_info,
            log_ok,
            log_warn,
            log_error,
        } = *self;
        [
            ("project", project),
            ("standalone", standalone),
            ("owned_by", owned_by),
            ("pull_request", pull_request),
            ("warning", warning),
            ("check", check),
            ("collapsed", collapsed),
            ("expanded", expanded),
            ("monitor_collapsed", monitor_collapsed),
            ("monitor_expanded", monitor_expanded),
            ("serving", serving),
            ("terminals", terminals),
            ("pin", pin),
            ("attention", attention),
            ("failed", failed),
            ("status_info", status_info),
            ("status_warning", status_warning),
            ("status_error", status_error),
            ("radio_selected", radio_selected),
            ("radio_unselected", radio_unselected),
            ("checkbox_open", checkbox_open),
            ("checkbox_checked", checkbox_checked),
            ("checkbox_unchecked", checkbox_unchecked),
            ("checkbox_close", checkbox_close),
            ("log_info", log_info),
            ("log_ok", log_ok),
            ("log_warn", log_warn),
            ("log_error", log_error),
        ]
    }
}

/// The rounded ends of a filled element (a name chip, a keycap, a badge, a
/// banner), drawn in the cells that hold its pads, brackets or half blocks in
/// the plain look, so the element keeps its width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RoundEnds {
    pub left: &'static str,
    pub right: &'static str,
}

impl RoundEnds {
    /// Powerline Extra's thick half circles, in every Nerd Font since v2 and
    /// drawn one cell wide in every variant, the non-Mono ones included.
    const NERD: RoundEnds = RoundEnds {
        // nf-ple-left_half_circle_thick
        left: "\u{E0B6}",
        // nf-ple-right_half_circle_thick
        right: "\u{E0B4}",
    };

    /// The style of an end around a body filled in `fill`: the fill as the
    /// glyph's color and no background, so the curve meets whatever surface
    /// is under it. It adds no modifier the fill adds: a terminal dims a
    /// glyph's color and never a background, so a dimmed end would come out
    /// darker than the body it closes. It keeps the ones the fill removes,
    /// which paint nothing and can mark what the end belongs to.
    fn end_style(fill: Style) -> Style {
        Style {
            fg: fill.bg,
            sub_modifier: fill.sub_modifier,
            ..Style::default()
        }
    }

    /// Whether `symbol` is the rounded end that opens a filled element.
    pub(crate) fn opens(symbol: &str) -> bool {
        symbol == RoundEnds::NERD.left
    }

    /// Whether `symbol` is the rounded end that closes a filled element.
    pub(crate) fn closes(symbol: &str) -> bool {
        symbol == RoundEnds::NERD.right
    }

    /// Blank every end in `area`, for a repaint that recolors cells and so
    /// takes away the fill an end closed, which would leave it a bare half
    /// circle where the plain look's pad goes blank.
    pub(crate) fn blank_in(self, buf: &mut ratatui::buffer::Buffer, area: ratatui::layout::Rect) {
        let area = area.intersection(buf.area);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                let cell = &mut buf[(x, y)];
                if cell.symbol() == self.left || cell.symbol() == self.right {
                    cell.set_symbol(" ");
                }
            }
        }
    }
}

/// `text` filled in `fill` and as wide as `" {text} "`: between `ends` when
/// the icon set has them, else between one-space pads in the fill.
pub(crate) fn filled_label(ends: Option<RoundEnds>, text: &str, fill: Style) -> Vec<Span<'static>> {
    match ends {
        None => vec![Span::styled(format!(" {text} "), fill)],
        Some(ends) => {
            let end = RoundEnds::end_style(fill);
            vec![
                Span::styled(ends.left, end),
                Span::styled(text.to_string(), fill),
                Span::styled(ends.right, end),
            ]
        }
    }
}

impl IconSet {
    /// The ends this set gives a filled element: rounded in the Nerd set, none
    /// in the plain set, where each element keeps its own.
    pub(crate) fn round_ends(self) -> Option<RoundEnds> {
        match self {
            IconSet::Nerd => Some(RoundEnds::NERD),
            IconSet::Plain => None,
        }
    }
}

/// The bundled `dux_dark` theme TOML, embedded at compile time so the default
/// path never depends on a file on disk.
const DUX_DARK_TOML: &str = include_str!("../../../assets/themes/dux_dark.toml");

const GITHUB_PR_OPEN_BG: OpalineColor = OpalineColor::new(35, 134, 54);
const GITHUB_PR_MERGED_BG: OpalineColor = OpalineColor::new(130, 80, 223);
const GITHUB_PR_CLOSED_BG: OpalineColor = OpalineColor::new(110, 54, 48);
// GitHub's draft gray: the tint for surfaces, and the lighter one for text on
// a dark background.
const GITHUB_PR_DRAFT_BG: OpalineColor = OpalineColor::new(110, 119, 129);
const GITHUB_PR_OPEN_LABEL: OpalineColor = OpalineColor::new(0, 255, 0);
const GITHUB_PR_MERGED_LABEL: OpalineColor = OpalineColor::new(170, 100, 220);
const GITHUB_PR_CLOSED_LABEL: OpalineColor = OpalineColor::new(140, 80, 80);
const GITHUB_PR_DRAFT_LABEL: OpalineColor = OpalineColor::new(139, 148, 158);

/// Every field is a `Color` or a plain value, so the palette is trivially
/// copyable and a background worker can be handed the theme it renders with.
#[derive(Clone, Copy)]
pub(crate) struct Theme {
    /// The icon set the frame draws with, so a helper that sees only the theme
    /// (a name chip, a key badge) draws the ends that set gives a filled
    /// element. A loaded theme starts in the plain set; the app sets this from
    /// `[ui] nerd_font_icons` before it draws each frame, and the server status
    /// screen when it loads its theme.
    pub icons: IconSet,
    /// Base surface color, pre-filled frame-wide so every cell no widget paints
    /// inherits the theme's background instead of the terminal default.
    pub app_bg: Color,
    /// Body-text color for plain bold or emphasis spans over `app_bg`; without
    /// it they fall through to the terminal default, invisible on light themes.
    pub text_fg: Color,
    pub header_fg: Color,
    pub header_bg: Color,
    pub header_label_fg: Color,
    pub header_separator_fg: Color,
    pub border_focused: Color,
    pub border_normal: Color,
    pub title_focused: Color,
    pub title_normal: Color,
    pub selection_fg: Color,
    pub selection_bg: Color,
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "a theme token a theme file may set, which no renderer reads"
        )
    )]
    pub project_icon: Color,
    pub project_missing_fg: Color,
    /// Foreground for the standalone star and directory label, an identity
    /// color quieter than the working, typing and attention cues.
    pub standalone_location_fg: Color,
    pub session_active: Color,
    pub session_detached: Color,
    pub session_exited: Color,
    /// Foreground for a session row whose worktree a worker is removing, told
    /// apart from `session_exited` by the renderer's `ITALIC`.
    pub session_deleting: Color,
    /// Foreground for the blinking attention glyph; a dedicated slot so themes
    /// tell "needs you" from the detached and warning states.
    pub session_attention: Color,
    /// Foreground for the "Typing" cue, kept distinct from the active,
    /// detached and attention states.
    pub session_typing: Color,
    /// Foreground for the "Working" cue while a row's PTY streams output,
    /// green like the web's `text-green-500` rather than the neutral active shade.
    pub session_working: Color,
    pub status_info_fg: Color,
    pub status_info_bg: Color,
    pub status_busy_fg: Color,
    pub status_busy_bg: Color,
    pub status_error_fg: Color,
    pub status_error_bg: Color,
    pub diff_add: Color,
    pub diff_remove: Color,
    pub diff_hunk: Color,
    pub diff_file_header: Color,
    pub file_status_fg: Color,
    pub hint_key_fg: Color,
    pub hint_bracket_fg: Color,
    pub hint_desc_fg: Color,
    pub hint_dim_key_fg: Color,
    pub hint_dim_bracket_fg: Color,
    pub hint_dim_desc_fg: Color,
    pub hint_bar_bg: Color,
    pub overlay_border: Color,
    /// Border ring of a modal refusing an outside click, flashed from
    /// `overlay_border`; defaults to the error color, which differs in every shipped theme.
    pub overlay_border_refused: Color,
    pub overlay_bg: Color,
    /// The fill inside an in-pane card's border ring: a pane card is not a
    /// modal, so it defaults to `app_bg` rather than `overlay_bg`.
    pub pane_card_bg: Color,
    pub overlay_dim_bg: Color,
    /// Never painted: the embedded-PTY caret is the host terminal's own cursor.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "a theme token a theme file may set, which no renderer reads"
        )
    )]
    pub prompt_cursor: Color,
    pub provider_label_fg: Color,
    pub branch_fg: Color,
    pub terminal_hint_fg: Color,
    pub scroll_indicator_fg: Color,
    pub scroll_indicator_bg: Color,
    pub warning_fg: Color,
    /// Text that reports something went well, in the theme's own success color
    /// rather than a diff color that happens to be green.
    pub success_fg: Color,
    /// Emphasis for the search-matched substring of a row label; a foreground,
    /// so the emphasis stays legible inside a tinted selection.
    pub search_match_fg: Color,
    pub button_active_fg: Color,
    pub button_confirm_border: Color,
    pub button_danger_border: Color,
    pub overlay_dim_fg: Color,
    pub diff_add_bg: Color,
    pub diff_remove_bg: Color,
    pub help_section_header_fg: Color,
    pub input_cursor_fg: Color,
    pub input_cursor_bg: Color,
    pub input_label_fg: Color,
    pub diff_binary_fg: Color,
    /// The marker for a file the repository excludes from diffs (`-diff` in
    /// `.gitattributes`): muted, since nothing is wrong with the file.
    pub diff_excluded_fg: Color,
    pub diff_stat_add_fg: Color,
    pub diff_stat_remove_fg: Color,
    pub nudge_border: Color,
    pub tip_pill_fg: Color,
    pub tip_pill_bg: Color,
    pub tip_text_fg: Color,
    pub tip_highlight_fg: Color,
    pub diff_line_number_fg: Color,
    pub diff_line_number_sep: Color,
    pub pr_open_bg: Color,
    pub pr_merged_bg: Color,
    pub pr_closed_bg: Color,
    pub pr_draft_bg: Color,
    pub pr_banner_fg: Color,
    pub pr_merged_label: Color,
    pub pr_closed_label: Color,
    pub pr_open_label: Color,
    pub pr_draft_label: Color,
    pub help_banner_fg: Color,
    pub help_banner_bg: Color,
    pub help_body_fg: Color,
}

/// Load a theme by name from the user's themes directory, the bundled
/// `dux-dark`, or an Opaline built-in; an unknown name is an error.
pub(crate) fn load(name: &str, paths: &DuxPaths) -> Result<Theme> {
    let user_path = paths.root.join("themes").join(format!("{name}.toml"));
    if user_path.exists() {
        return load_from_file(&user_path)
            .with_context(|| format!("failed to load user theme {}", user_path.display()));
    }

    if name == DEFAULT_THEME_NAME {
        return load_from_str(DUX_DARK_TOML)
            .context("bundled dux-dark theme failed to load (this is a dux bug)");
    }

    // Opaline's registry ids are kebab-case; translate before the lookup and
    // also try the name as given, for a config that already hyphenated it.
    let candidates: [String; 2] = [name.replace('_', "-"), name.to_string()];
    for candidate in &candidates {
        if let Some(mut theme) = opaline::load_by_name(candidate) {
            register_dux_defaults(&mut theme);
            return Ok(Theme::from_opaline(&theme));
        }
    }

    Err(anyhow::anyhow!(
        "unknown theme '{name}': try '{DEFAULT_THEME_NAME}', a built-in name like \
         'catppuccin_mocha' / 'nord' / 'tokyo_night', or place a TOML file at \
         {}/themes/<name>.toml",
        paths.root.display()
    ))
}

/// Load a theme by name, falling back to the bundled `dux-dark` with a
/// status-line warning when the lookup fails.
pub(crate) fn load_or_fallback(name: &str, paths: &DuxPaths) -> (Theme, Option<String>) {
    match load(name, paths) {
        Ok(theme) => (theme, None),
        Err(err) => {
            crate::logger::warn(&format!("theme load failed: {err:#}"));
            (
                Theme::fallback(),
                Some(format!(
                    "Theme '{name}' could not be loaded, so dux fell back to {DEFAULT_THEME_NAME}. \
                     See dux.log for details."
                )),
            )
        }
    }
}

fn load_from_file(path: &Path) -> Result<Theme> {
    let mut theme = opaline::load_from_file(path)
        .with_context(|| format!("opaline failed to parse {}", path.display()))?;
    register_dux_defaults(&mut theme);
    Ok(Theme::from_opaline(&theme))
}

fn load_from_str(toml_str: &str) -> Result<Theme> {
    let mut theme =
        opaline::load_from_str(toml_str, None).context("opaline failed to parse TOML")?;
    register_dux_defaults(&mut theme);
    Ok(Theme::from_opaline(&theme))
}

/// Inject the derived `dux.*` defaults into a theme that does not define them,
/// so generic Opaline built-ins drive the dux UI and dux-aware themes can override each token.
#[expect(
    clippy::too_many_lines,
    reason = "one default per dux theme token, derived from the theme's semantic colors"
)]
fn register_dux_defaults(theme: &mut OpalineTheme) {
    // Resolve the standard Opaline tokens once; theme.color() returns FALLBACK
    // gray for a missing token, which keeps unknown themes legible.
    let text_primary = theme.color("text.primary");
    let text_muted = theme.color("text.muted");
    let text_dim = theme.color("text.dim");
    let bg_base = theme.color("bg.base");
    let bg_panel = theme.color("bg.panel");
    theme.register_default_token("dux.app_bg", bg_base);
    theme.register_default_token("dux.text_fg", text_primary);
    let bg_highlight = theme.color("bg.highlight");
    let bg_active = theme.color("bg.active");
    let accent_primary = theme.color("accent.primary");
    let accent_secondary = theme.color("accent.secondary");
    let border_focused = theme.color("border.focused");
    let border_unfocused = theme.color("border.unfocused");
    let success = theme.color("success");
    let error = theme.color("error");
    let warning = theme.color("warning");
    let info = theme.color("info");

    // Header / chrome
    theme.register_default_token("dux.header_fg", text_primary);
    theme.register_default_token("dux.header_bg", bg_base);
    theme.register_default_token("dux.header_label_fg", text_muted);
    theme.register_default_token("dux.header_separator_fg", border_unfocused);

    // Borders & titles
    theme.register_default_token("dux.border_focused", border_focused);
    theme.register_default_token("dux.border_normal", border_unfocused);
    theme.register_default_token("dux.title_focused", accent_primary);
    theme.register_default_token("dux.title_normal", text_muted);

    // Selection
    theme.register_default_token("dux.selection_fg", bg_base);
    theme.register_default_token("dux.selection_bg", accent_primary);

    // Projects & sessions
    theme.register_default_token("dux.project_icon", accent_primary);
    theme.register_default_token("dux.project_missing_fg", warning);
    theme.register_default_token("dux.standalone_location_fg", info);
    theme.register_default_token("dux.session_active", text_primary);
    theme.register_default_token("dux.session_detached", warning);
    theme.register_default_token("dux.session_exited", text_dim);
    theme.register_default_token("dux.session_deleting", text_dim);
    theme.register_default_token("dux.session_attention", accent_primary);
    theme.register_default_token("dux.session_typing", accent_secondary);
    theme.register_default_token("dux.session_working", success);

    // Status line
    theme.register_default_token("dux.status_info_fg", text_muted);
    theme.register_default_token("dux.status_info_bg", bg_panel);
    theme.register_default_token("dux.status_busy_fg", warning);
    theme.register_default_token("dux.status_busy_bg", bg_panel);
    theme.register_default_token("dux.status_error_fg", error);
    theme.register_default_token("dux.status_error_bg", bg_panel);

    // Diff
    theme.register_default_token("dux.diff_add", success);
    theme.register_default_token("dux.diff_remove", error);
    theme.register_default_token("dux.diff_hunk", accent_secondary);
    theme.register_default_token("dux.diff_file_header", text_primary);
    theme.register_default_token("dux.file_status_fg", warning);
    theme.register_default_token("dux.diff_add_bg", bg_panel);
    theme.register_default_token("dux.diff_remove_bg", bg_panel);
    theme.register_default_token("dux.diff_binary_fg", warning);
    theme.register_default_token("dux.diff_excluded_fg", text_muted);
    theme.register_default_token("dux.diff_stat_add_fg", success);
    theme.register_default_token("dux.diff_stat_remove_fg", error);
    theme.register_default_token("dux.diff_line_number_fg", text_dim);
    theme.register_default_token("dux.diff_line_number_sep", border_unfocused);

    // Hint / footer bar
    theme.register_default_token("dux.hint_key_fg", accent_primary);
    theme.register_default_token("dux.hint_bracket_fg", text_dim);
    theme.register_default_token("dux.hint_desc_fg", text_muted);
    theme.register_default_token("dux.hint_dim_key_fg", text_dim);
    theme.register_default_token("dux.hint_dim_bracket_fg", border_unfocused);
    theme.register_default_token("dux.hint_dim_desc_fg", text_dim);
    theme.register_default_token("dux.hint_bar_bg", bg_panel);

    // Overlays
    theme.register_default_token("dux.overlay_border", border_focused);
    theme.register_default_token("dux.overlay_border_refused", error);
    theme.register_default_token("dux.overlay_bg", bg_panel);
    // Read back rather than `bg_base`, so a theme that sets `dux.app_bg` itself
    // gets pane cards on that surface too.
    let app_bg = theme.color("dux.app_bg");
    theme.register_default_token("dux.pane_card_bg", app_bg);
    theme.register_default_token("dux.overlay_dim_bg", bg_base);
    theme.register_default_token("dux.overlay_dim_fg", text_dim);
    theme.register_default_token("dux.prompt_cursor", accent_primary);

    // Provider / branch / scrollback
    theme.register_default_token("dux.provider_label_fg", text_muted);
    theme.register_default_token("dux.branch_fg", accent_primary);
    theme.register_default_token("dux.terminal_hint_fg", text_dim);
    theme.register_default_token("dux.scroll_indicator_fg", text_primary);
    theme.register_default_token("dux.scroll_indicator_bg", bg_active);
    theme.register_default_token("dux.warning_fg", warning);
    theme.register_default_token("dux.success_fg", success);
    // Search-hit emphasis: the warning hue doubles as a find/highlight accent
    // (the conventional "search match" yellow) and is defined by every theme.
    theme.register_default_token("dux.search_match_fg", warning);

    // Buttons
    theme.register_default_token("dux.button_active_fg", text_primary);
    theme.register_default_token("dux.button_confirm_border", accent_primary);
    theme.register_default_token("dux.button_danger_border", error);

    // Help overlay
    theme.register_default_token("dux.help_section_header_fg", accent_primary);
    theme.register_default_token("dux.help_banner_fg", bg_base);
    theme.register_default_token("dux.help_banner_bg", accent_primary);
    theme.register_default_token("dux.help_body_fg", text_muted);

    // Input
    theme.register_default_token("dux.input_cursor_fg", bg_base);
    theme.register_default_token("dux.input_cursor_bg", text_primary);
    theme.register_default_token("dux.input_label_fg", text_primary);

    // Misc UI surfaces
    theme.register_default_token("dux.nudge_border", warning);
    theme.register_default_token("dux.tip_pill_fg", text_primary);
    theme.register_default_token("dux.tip_pill_bg", bg_highlight);
    theme.register_default_token("dux.tip_text_fg", text_dim);
    theme.register_default_token("dux.tip_highlight_fg", accent_secondary);

    // Pull request colors default to GitHub's PR palette rather than the
    // theme's semantic colors; a theme can still override the `dux.pr_*` tokens.
    theme.register_default_token("dux.pr_open_bg", GITHUB_PR_OPEN_BG);
    theme.register_default_token("dux.pr_merged_bg", GITHUB_PR_MERGED_BG);
    theme.register_default_token("dux.pr_closed_bg", GITHUB_PR_CLOSED_BG);
    theme.register_default_token("dux.pr_draft_bg", GITHUB_PR_DRAFT_BG);
    theme.register_default_token("dux.pr_banner_fg", OpalineColor::WHITE);
    theme.register_default_token("dux.pr_open_label", GITHUB_PR_OPEN_LABEL);
    theme.register_default_token("dux.pr_merged_label", GITHUB_PR_MERGED_LABEL);
    theme.register_default_token("dux.pr_closed_label", GITHUB_PR_CLOSED_LABEL);
    theme.register_default_token("dux.pr_draft_label", GITHUB_PR_DRAFT_LABEL);
}

/// Convert an [`OpalineColor`] to a [`ratatui::style::Color`], remapping the
/// canonical RGB values back to named ANSI colors so the terminal profile decides them.
/// Blend `top` over `bottom` at `alpha` (0.0 = all bottom, 1.0 = all top); only
/// RGB colors blend, anything else returns `bottom`.
fn blend_over(top: Color, bottom: Color, alpha: f32) -> Color {
    match (top, bottom) {
        (Color::Rgb(tr, tg, tb), Color::Rgb(br, bg, bb)) => {
            let mix = |t: u8, b: u8| {
                f32_to_u8_saturating((f32::from(t) * alpha + f32::from(b) * (1.0 - alpha)).round())
            };
            Color::Rgb(mix(tr, br), mix(tg, bg), mix(tb, bb))
        }
        _ => bottom,
    }
}

fn into_ratatui(color: OpalineColor) -> Color {
    match (color.r, color.g, color.b) {
        (0, 0, 0) => Color::Black,
        (255, 255, 255) => Color::White,
        (255, 0, 0) => Color::Red,
        (0, 255, 0) => Color::Green,
        (255, 255, 0) => Color::Yellow,
        (0, 0, 255) => Color::Blue,
        (255, 0, 255) => Color::Magenta,
        (0, 255, 255) => Color::Cyan,
        (128, 128, 128) => Color::DarkGray,
        (r, g, b) => Color::Rgb(r, g, b),
    }
}

/// Whether a pane, field or control has keyboard focus, which picks its
/// focused or resting look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusState {
    /// It has focus.
    Focused,
    /// It does not.
    Unfocused,
}

impl FocusState {
    /// Whether the control at `stop` has focus while focus rests on `current`.
    pub(crate) fn of<T: PartialEq + Copy>(current: T, stop: T) -> Self {
        if current == stop {
            Self::Focused
        } else {
            Self::Unfocused
        }
    }
}

impl Theme {
    /// Whether the app background is lighter than the body text, which decides
    /// which of the two is a QR code's ink; an unmeasurable color counts as dark.
    pub(crate) fn background_is_lighter_than_text(&self) -> bool {
        let luma = |color: Color| {
            blendable_rgb(color).map(|(r, g, b)| {
                0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)
            })
        };
        match (luma(self.app_bg), luma(self.text_fg)) {
            (Some(bg), Some(text)) => bg > text,
            _ => false,
        }
    }

    /// Build a [`Theme`] from a fully-resolved Opaline theme, reading each
    /// `dux.<field>` token that [`register_dux_defaults`] has filled in.
    pub(crate) fn from_opaline(theme: &OpalineTheme) -> Self {
        let pick = |token: &str| into_ratatui(theme.color(token));
        Self {
            icons: IconSet::Plain,
            app_bg: pick("dux.app_bg"),
            text_fg: pick("dux.text_fg"),
            header_fg: pick("dux.header_fg"),
            header_bg: pick("dux.header_bg"),
            header_label_fg: pick("dux.header_label_fg"),
            header_separator_fg: pick("dux.header_separator_fg"),
            border_focused: pick("dux.border_focused"),
            border_normal: pick("dux.border_normal"),
            title_focused: pick("dux.title_focused"),
            title_normal: pick("dux.title_normal"),
            selection_fg: pick("dux.selection_fg"),
            selection_bg: pick("dux.selection_bg"),
            project_icon: pick("dux.project_icon"),
            project_missing_fg: pick("dux.project_missing_fg"),
            standalone_location_fg: pick("dux.standalone_location_fg"),
            session_active: pick("dux.session_active"),
            session_detached: pick("dux.session_detached"),
            session_exited: pick("dux.session_exited"),
            session_deleting: pick("dux.session_deleting"),
            session_attention: pick("dux.session_attention"),
            session_typing: pick("dux.session_typing"),
            session_working: pick("dux.session_working"),
            status_info_fg: pick("dux.status_info_fg"),
            status_info_bg: pick("dux.status_info_bg"),
            status_busy_fg: pick("dux.status_busy_fg"),
            status_busy_bg: pick("dux.status_busy_bg"),
            status_error_fg: pick("dux.status_error_fg"),
            status_error_bg: pick("dux.status_error_bg"),
            diff_add: pick("dux.diff_add"),
            diff_remove: pick("dux.diff_remove"),
            diff_hunk: pick("dux.diff_hunk"),
            diff_file_header: pick("dux.diff_file_header"),
            file_status_fg: pick("dux.file_status_fg"),
            hint_key_fg: pick("dux.hint_key_fg"),
            hint_bracket_fg: pick("dux.hint_bracket_fg"),
            hint_desc_fg: pick("dux.hint_desc_fg"),
            hint_dim_key_fg: pick("dux.hint_dim_key_fg"),
            hint_dim_bracket_fg: pick("dux.hint_dim_bracket_fg"),
            hint_dim_desc_fg: pick("dux.hint_dim_desc_fg"),
            hint_bar_bg: pick("dux.hint_bar_bg"),
            overlay_border: pick("dux.overlay_border"),
            overlay_border_refused: pick("dux.overlay_border_refused"),
            overlay_bg: pick("dux.overlay_bg"),
            pane_card_bg: pick("dux.pane_card_bg"),
            overlay_dim_bg: pick("dux.overlay_dim_bg"),
            prompt_cursor: pick("dux.prompt_cursor"),
            provider_label_fg: pick("dux.provider_label_fg"),
            branch_fg: pick("dux.branch_fg"),
            terminal_hint_fg: pick("dux.terminal_hint_fg"),
            scroll_indicator_fg: pick("dux.scroll_indicator_fg"),
            scroll_indicator_bg: pick("dux.scroll_indicator_bg"),
            warning_fg: pick("dux.warning_fg"),
            success_fg: pick("dux.success_fg"),
            search_match_fg: pick("dux.search_match_fg"),
            button_active_fg: pick("dux.button_active_fg"),
            button_confirm_border: pick("dux.button_confirm_border"),
            button_danger_border: pick("dux.button_danger_border"),
            overlay_dim_fg: pick("dux.overlay_dim_fg"),
            diff_add_bg: pick("dux.diff_add_bg"),
            diff_remove_bg: pick("dux.diff_remove_bg"),
            help_section_header_fg: pick("dux.help_section_header_fg"),
            input_cursor_fg: pick("dux.input_cursor_fg"),
            input_cursor_bg: pick("dux.input_cursor_bg"),
            input_label_fg: pick("dux.input_label_fg"),
            diff_binary_fg: pick("dux.diff_binary_fg"),
            diff_excluded_fg: pick("dux.diff_excluded_fg"),
            diff_stat_add_fg: pick("dux.diff_stat_add_fg"),
            diff_stat_remove_fg: pick("dux.diff_stat_remove_fg"),
            nudge_border: pick("dux.nudge_border"),
            tip_pill_fg: pick("dux.tip_pill_fg"),
            tip_pill_bg: pick("dux.tip_pill_bg"),
            tip_text_fg: pick("dux.tip_text_fg"),
            tip_highlight_fg: pick("dux.tip_highlight_fg"),
            diff_line_number_fg: pick("dux.diff_line_number_fg"),
            diff_line_number_sep: pick("dux.diff_line_number_sep"),
            pr_open_bg: pick("dux.pr_open_bg"),
            pr_merged_bg: pick("dux.pr_merged_bg"),
            pr_closed_bg: pick("dux.pr_closed_bg"),
            pr_draft_bg: pick("dux.pr_draft_bg"),
            pr_banner_fg: pick("dux.pr_banner_fg"),
            pr_merged_label: pick("dux.pr_merged_label"),
            pr_closed_label: pick("dux.pr_closed_label"),
            pr_open_label: pick("dux.pr_open_label"),
            pr_draft_label: pick("dux.pr_draft_label"),
            help_banner_fg: pick("dux.help_banner_fg"),
            help_banner_bg: pick("dux.help_banner_bg"),
            help_body_fg: pick("dux.help_body_fg"),
        }
    }

    /// Last-resort theme: the bundled `dux-dark` embedded at compile time, so
    /// it cannot fail to load.
    pub(crate) fn fallback() -> Self {
        load_from_str(DUX_DARK_TOML).expect("bundled dux-dark theme must always parse")
    }

    /// The original dux dark palette, equivalent to [`Self::fallback`], kept
    /// for tests and snapshots.
    #[cfg(test)]
    pub(crate) fn default_dark() -> Self {
        Self::fallback()
    }

    pub(crate) fn header_style(&self) -> Style {
        Style::default().fg(self.header_fg).bg(self.header_bg)
    }

    pub(crate) fn border_style(&self, focused: FocusState) -> Style {
        if focused == FocusState::Focused {
            Style::default().fg(self.border_focused)
        } else {
            Style::default().fg(self.border_normal)
        }
    }

    pub(crate) fn title_style(&self, focused: FocusState) -> Style {
        if focused == FocusState::Focused {
            Style::default()
                .fg(self.title_focused)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.title_normal)
        }
    }

    /// Deliberately not `border_focused`, which `overlay_border` defaults to: the
    /// focused state is `button_active_fg` plus BOLD, so the two always differ.
    pub(crate) fn overlay_field_border_style(&self, focused: FocusState) -> Style {
        if focused == FocusState::Focused {
            Style::default()
                .fg(self.button_active_fg)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(self.overlay_border)
        }
    }

    /// The modal surface as a style: the dialog body text on the modal
    /// background, so prose that sets no color reads in the theme's text color.
    pub(crate) fn overlay_surface_style(&self) -> Style {
        Style::default().fg(self.text_fg).bg(self.overlay_bg)
    }

    /// The pane card surface: the body text on `pane_card_bg`, the pane's own
    /// surface rather than the modal one.
    pub(crate) fn pane_card_surface_style(&self) -> Style {
        Style::default().fg(self.text_fg).bg(self.pane_card_bg)
    }

    /// The name chip style: the dialog body's colors swapped, carrying
    /// [`NAME_CHIP_MARKER`] so the line wrapper keeps a chip unbroken.
    pub(crate) fn name_style(&self) -> Style {
        Style::default()
            .fg(self.overlay_bg)
            .bg(self.text_fg)
            .remove_modifier(NAME_CHIP_MARKER)
    }

    /// The name chip inside words drawn in `words`, faded as they are. In one of
    /// the theme's quiet tones the chip's background is that tone instead of the
    /// body text; in dimmed words it is the dimmest hint tone and the letters
    /// carry the dim, since a terminal dims letters and not backgrounds. Words
    /// at full strength get [`Self::name_style`] unchanged.
    pub(crate) fn name_style_in(&self, words: Style) -> Style {
        let chip = self.name_style();
        if words.add_modifier.contains(Modifier::DIM) {
            return chip.bg(self.hint_dim_desc_fg).add_modifier(Modifier::DIM);
        }
        let tone = words
            .fg
            .filter(|fg| *fg != self.text_fg && self.quiet_tones().contains(fg))
            .unwrap_or(self.text_fg);
        chip.bg(tone)
    }

    /// The tones of quiet words (hints, tips, the status line's information),
    /// in which a chip takes the tone as its background.
    pub(crate) fn quiet_tones(&self) -> [Color; 4] {
        [
            self.hint_desc_fg,
            self.hint_dim_desc_fg,
            self.tip_text_fg,
            self.status_info_fg,
        ]
    }

    pub(crate) fn selection_style(&self) -> Style {
        Style::default()
            .fg(self.selection_fg)
            .bg(self.selection_bg)
            .add_modifier(Modifier::BOLD)
    }

    /// The cursor on a picker row that cannot be picked: the dimmed description
    /// tone with the modal surface as its text, so it never reads as a pickable selection.
    pub(crate) fn unavailable_selection_style(&self) -> Style {
        Style::default()
            .fg(self.overlay_bg)
            .bg(self.hint_dim_desc_fg)
    }

    /// A faint accent-bar tint: the selection color blended a little over the
    /// app background, falling back to the app background when either is not RGB.
    pub(crate) fn selection_bar_tint(&self) -> Color {
        blend_over(self.selection_bg, self.app_bg, 0.16)
    }

    /// The status line's mark for `tone` in `glyphs` and its color; busy is
    /// always the dot, since the spinner beside it carries that tone.
    pub(crate) fn status_dot(
        &self,
        tone: crate::statusline::StatusTone,
        glyphs: &Glyphs,
    ) -> (&'static str, Color) {
        match tone {
            crate::statusline::StatusTone::Info => (glyphs.status_info, self.session_active),
            crate::statusline::StatusTone::Busy => (DOT_GLYPH, self.session_detached),
            crate::statusline::StatusTone::Warning => (glyphs.status_warning, self.warning_fg),
            crate::statusline::StatusTone::Error => (glyphs.status_error, self.status_error_fg),
        }
    }

    pub(crate) fn session_dot(&self, status: crate::model::SessionStatus) -> (&'static str, Color) {
        match status {
            crate::model::SessionStatus::Active => ("●", self.session_active),
            crate::model::SessionStatus::Detached => ("◎", self.session_detached),
            crate::model::SessionStatus::Exited => ("○", self.session_exited),
        }
    }

    /// The ends a filled element takes in the frame's icon set (see
    /// [`IconSet::round_ends`]).
    pub(crate) fn round_ends(&self) -> Option<RoundEnds> {
        self.icons.round_ends()
    }

    /// A key badge with no background of its own, so it takes the background of
    /// whatever it is painted over; with rounded ends it is a keycap instead
    /// (see [`Self::keycap_spans`]).
    pub(crate) fn key_badge_default<'a>(&self, key: &'a str) -> Vec<Span<'a>> {
        match self.round_ends() {
            None => badge_spans(key, self.hint_bracket_fg, self.hint_key_fg),
            Some(ends) => self.keycap_spans(key, ends, Style::default().fg(self.hint_desc_fg)),
        }
    }

    /// [`Self::key_badge_default`] in the dimmed hint colors a pane's hint row
    /// uses.
    pub(crate) fn dim_key_badge_default<'a>(&self, key: &'a str) -> Vec<Span<'a>> {
        self.dim_key_badge_in(key, Style::default().fg(self.hint_dim_desc_fg))
    }

    /// The dimmed key badge inside words drawn in `words`, outside a hint line;
    /// with rounded ends it is a keycap filled as a name chip in those words is.
    pub(crate) fn dim_key_badge_in<'a>(&self, key: &'a str, words: Style) -> Vec<Span<'a>> {
        match self.round_ends() {
            None => badge_spans(key, self.hint_dim_bracket_fg, self.hint_dim_key_fg),
            Some(ends) => self.keycap_spans(key, ends, words),
        }
    }

    /// A keycap as wide as the badge: the key bold, filled as a name chip in
    /// words drawn in `words` is, between rounded ends in the cells of the
    /// brackets. It is not a name chip, so it carries no chip marker.
    fn keycap_spans(&self, key: &str, ends: RoundEnds, words: Style) -> Vec<Span<'static>> {
        let chip = self.name_style_in(words);
        let fill = Style {
            fg: chip.fg,
            bg: chip.bg,
            add_modifier: chip.add_modifier,
            ..Style::default()
        }
        .add_modifier(Modifier::BOLD);
        filled_label(Some(ends), key, fill)
    }
}

/// `<key>`: the brackets in `bracket`, the key bold in `key_fg`, no background.
fn badge_spans(key: &str, bracket: Color, key_fg: Color) -> Vec<Span<'_>> {
    vec![
        Span::styled("<", Style::default().fg(bracket)),
        Span::styled(
            key,
            Style::default().fg(key_fg).add_modifier(Modifier::BOLD),
        ),
        Span::styled(">", Style::default().fg(bracket)),
    ]
}

/// What makes a style a name chip's: this modifier in the style's REMOVE set, so
/// a chip is told apart structurally rather than by its colors and survives `Style::patch`.
pub(crate) const NAME_CHIP_MARKER: Modifier = Modifier::HIDDEN;

/// Whether `style` is a name chip's: whether it carries [`NAME_CHIP_MARKER`].
pub(crate) fn is_name_chip(style: Style) -> bool {
    style.sub_modifier.contains(NAME_CHIP_MARKER)
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_unfocused_part_cell_goes_grey_and_fades_toward_the_pane_background() {
        let pane = Color::Rgb(0, 0, 0);
        // Pure red is luma 76; a fifth of the way to black is 61.
        assert_eq!(
            unfocused_part_color(Color::Rgb(255, 0, 0), pane),
            Some(Color::Rgb(61, 61, 61))
        );
        // A palette index and a named color resolve to the same channels first.
        assert_eq!(
            unfocused_part_color(Color::Indexed(196), pane),
            Some(Color::Rgb(61, 61, 61))
        );
        assert_eq!(
            unfocused_part_color(Color::Red, pane),
            Some(Color::Rgb(61, 61, 61))
        );
        // The terminal's own default has no channels to grey.
        assert_eq!(unfocused_part_color(Color::Reset, pane), None);
    }

    use super::*;

    #[test]
    fn the_working_word_rests_at_the_working_token_and_dips_toward_muted() {
        let working = Color::Rgb(0x22, 0xc5, 0x5e);
        let muted = Color::Rgb(0x64, 0x64, 0x64);
        // Step 0 is the top of the pulse: the untouched working token.
        assert_eq!(working_word_color(working, muted, 0), working);
        // The two mid cells are the same shade, and the floor is the dimmest.
        assert_eq!(
            working_word_color(working, muted, 1),
            working_word_color(working, muted, 3)
        );
        let (Color::Rgb(_, mid_g, _), Color::Rgb(_, floor_g, _)) = (
            working_word_color(working, muted, 1),
            working_word_color(working, muted, 2),
        ) else {
            panic!("expected RGB shades");
        };
        assert!(floor_g < mid_g && mid_g < 0xc5);
    }

    #[test]
    fn the_working_word_dips_the_shared_mute_fraction_toward_muted() {
        let working = Color::Rgb(0, 0, 0);
        let muted = Color::Rgb(255, 255, 255);
        let dimmest = (0..8)
            .map(|step| match working_word_color(working, muted, step) {
                Color::Rgb(r, _, _) => r,
                other => panic!("expected an RGB shade, got {other:?}"),
            })
            .max()
            .expect("eight cells");
        let expected = (255.0 * dux_core::working_cue::PULSE_MUTE_FRACTION).round();
        assert!(
            (f32::from(dimmest) - expected).abs() < f32::EPSILON,
            "the dip lands {dimmest}/255 toward muted; PULSE_MUTE_FRACTION says {expected}"
        );
    }

    #[test]
    fn the_working_word_stays_visibly_green_at_the_floor() {
        // The bottom of the pulse is a dip, not a fade-out: the floor shade must
        // still read as the working color rather than as the grey beside it.
        let working = Color::Rgb(0x22, 0xc5, 0x5e);
        let muted = Color::Rgb(0x64, 0x64, 0x64);
        let Color::Rgb(r, g, b) = working_word_color(working, muted, 2) else {
            panic!("expected an RGB shade");
        };
        assert!(
            g > r + 30 && g > b + 30,
            "the floor shade ({r},{g},{b}) has lost its green"
        );
    }

    #[test]
    fn a_named_token_still_pulses_and_still_rests_by_name() {
        // A named ANSI working color must not stop the pulse dead. It blends
        // through its canonical channels, while the resting cell keeps the
        // NAME so the terminal's own profile still picks that shade.
        let muted = Color::Rgb(0x64, 0x64, 0x64);
        assert_eq!(working_word_color(Color::Green, muted, 0), Color::Green);
        assert_ne!(working_word_color(Color::Green, muted, 2), Color::Green);
        assert_eq!(
            working_word_color(Color::Green, muted, 2),
            working_word_color(Color::Rgb(0, 255, 0), muted, 2)
        );
    }

    #[test]
    fn a_token_with_no_rgb_behind_it_rests_rather_than_being_guessed_at() {
        // A 256-color index resolves through the terminal's palette and has no
        // channels dux can mix, so the word holds its shade rather than
        // inventing one.
        assert_eq!(
            working_word_color(Color::Indexed(42), Color::Rgb(1, 2, 3), 2),
            Color::Indexed(42)
        );
    }

    /// Every icon in BOTH sets must be a single bare codepoint that occupies
    /// exactly one terminal cell, measured through the same `CellWidth` trait
    /// the row layout advances columns with (ratatui-core over unicode-width),
    /// not through an assumption about the codepoint. A wide glyph, or a
    /// variation selector asking the host for a two-cell emoji, would shear
    /// every row that carries it; this pin is the gate for changing any glyph.
    #[test]
    fn every_glyph_in_both_sets_is_one_bare_codepoint_one_cell_wide() {
        use ratatui::buffer::CellWidth;
        for (set_name, set) in [("plain", Glyphs::PLAIN), ("nerd", Glyphs::NERD)] {
            for (name, glyph) in set.all() {
                assert_eq!(
                    glyph.chars().count(),
                    1,
                    "{set_name} {name} must be one bare codepoint: {glyph:?}"
                );
                assert_eq!(
                    glyph.cell_width(),
                    1,
                    "{set_name} {name} must be one cell wide in the width machinery the rows trust"
                );
            }
        }
    }

    /// The plain set is the default the docs describe, so its identity marks
    /// are pinned by codepoint: the reference mark for a project (the folder
    /// emoji it replaced does not render in the stock macOS fonts), the
    /// eight-pointed star for a standalone row, and the arrow, pin and monitor
    /// triangles the Nerd set's choices sit beside.
    #[test]
    fn the_plain_set_marks_a_project_with_the_reference_mark() {
        assert_eq!(Glyphs::PLAIN.project, "\u{203B}");
        assert_eq!(Glyphs::PLAIN.standalone, "\u{2737}");
        assert_eq!(Glyphs::PLAIN.owned_by, "\u{21B3}");
        assert_eq!(Glyphs::PLAIN.pin, "\u{26B2}");
        assert_eq!(Glyphs::PLAIN.monitor_collapsed, "\u{25B6}");
        assert_eq!(Glyphs::PLAIN.monitor_expanded, "\u{25BC}");
        assert_eq!(
            Glyphs::for_config(crate::theme::IconSet::Plain),
            &Glyphs::PLAIN
        );
    }

    /// The Nerd set is pinned against the official glyph names, and must differ
    /// from the plain set glyph for glyph, or that icon does not belong in the
    /// set; the owned-by arrow is the one mark both sets share. Neither set
    /// has a glyph in U+F500 to U+FD46 (other icons in fonts patched before
    /// Nerd Fonts 3) or in the Material Design range from U+F0001 (missing
    /// from those fonts).
    #[test]
    fn the_nerd_set_uses_current_nerd_font_codepoints() {
        assert_eq!(Glyphs::NERD.project, "\u{F401}", "nf-oct-repo");
        assert_eq!(Glyphs::NERD.standalone, "\u{F005}", "nf-fa-star");
        assert_eq!(Glyphs::NERD.pin, "\u{F435}", "nf-oct-pin");
        assert_eq!(Glyphs::NERD.owned_by, Glyphs::PLAIN.owned_by);
        assert_eq!(Glyphs::NERD.attention, "\u{F0F3}", "nf-fa-bell");
        assert_eq!(Glyphs::NERD.failed, "\u{F057}", "nf-fa-times_circle");
        assert_eq!(Glyphs::NERD.status_info, "\u{F05A}", "nf-fa-info_circle");
        assert_eq!(Glyphs::NERD.status_warning, "\u{F071}", "nf-fa-warning");
        assert_eq!(Glyphs::NERD.status_error, "\u{F057}", "nf-fa-times_circle");
        assert_eq!(Glyphs::NERD.radio_selected, "\u{F192}", "nf-fa-circle_dot");
        assert_eq!(Glyphs::NERD.radio_unselected, "\u{F10C}", "nf-fa-circle_o");
        assert_eq!(
            Glyphs::NERD.checkbox_checked,
            "\u{F14A}",
            "nf-fa-square_check"
        );
        assert_eq!(
            Glyphs::NERD.checkbox_unchecked,
            "\u{F096}",
            "nf-fa-square_o"
        );
        assert_eq!(Glyphs::NERD.log_info, "\u{F061}", "nf-fa-arrow_right");
        assert_eq!(Glyphs::NERD.log_ok, "\u{F00C}", "nf-fa-check");
        assert_eq!(Glyphs::NERD.log_warn, "\u{F071}", "nf-fa-warning");
        assert_eq!(Glyphs::NERD.log_error, "\u{F467}", "nf-oct-x");
        assert_eq!(
            Glyphs::NERD.monitor_collapsed,
            "\u{F44A}",
            "nf-oct-triangle_right"
        );
        assert_eq!(
            Glyphs::NERD.monitor_expanded,
            "\u{F44B}",
            "nf-oct-triangle_down"
        );
        assert_eq!(
            Glyphs::for_config(crate::theme::IconSet::Nerd),
            &Glyphs::NERD
        );
        for (set, glyphs) in [("plain", &Glyphs::PLAIN), ("nerd", &Glyphs::NERD)] {
            for (name, glyph) in glyphs.all() {
                for cp in glyph.chars().map(u32::from) {
                    assert!(
                        !(0xF500..=0xFD46).contains(&cp) && cp < 0xF0001,
                        "{set} {name} uses U+{cp:X}, which Nerd Fonts 2 or 3 does not draw as one icon"
                    );
                }
            }
        }
        let plain = Glyphs::PLAIN.all();
        for (index, (name, glyph)) in Glyphs::NERD.all().into_iter().enumerate() {
            // The owner chose the plain arrow for this mark.
            if name != "owned_by" {
                assert_ne!(glyph, plain[index].1, "nerd {name} matches the plain glyph");
            }
        }
    }

    /// A modal that refuses an outside click flashes its border ring from
    /// `overlay_border` to `overlay_border_refused` (see
    /// `app::overlay_dismiss`). That cue is invisible in any theme where the
    /// two happen to be the same colour, so assert the difference across every
    /// theme dux can actually load rather than assuming it.
    ///
    /// Real, not hypothetical: all three `ayu` themes give `warning_fg` and
    /// `overlay_border` the same value, so a cue drawn in `warning_fg` is
    /// invisible for those users.
    #[test]
    fn the_modal_refusal_flash_is_visible_in_every_loadable_theme() {
        let (_dir, paths) = scratch_paths();
        let listings = discover_available(&paths);
        assert!(
            listings.len() > 1,
            "expected the bundled theme plus built-ins, got {}",
            listings.len()
        );
        for listing in listings {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            assert_ne!(
                theme.overlay_border_refused, theme.overlay_border,
                "theme {} would render the refusal flash invisibly",
                listing.id
            );
        }
    }

    /// A dialog says what a delete destroys in `button_danger_border`, the
    /// destructive confirm's colour, and cautions in `warning_fg`; in a theme
    /// where the two match, a person cannot tell a loss from a caution.
    #[test]
    fn a_loss_and_a_caution_differ_in_every_loadable_theme() {
        let (_dir, paths) = scratch_paths();
        for listing in discover_available(&paths) {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            assert_ne!(
                theme.button_danger_border, theme.warning_fg,
                "theme {} paints a loss like a caution",
                listing.id
            );
        }
    }

    /// The cursor on a picker row that cannot be picked has to read as a
    /// cursor (it stands off the modal surface) and as not a pick (it is not
    /// the selection bar), in every theme dux can load.
    #[test]
    fn the_unavailable_selection_is_its_own_look_in_every_loadable_theme() {
        let (_dir, paths) = scratch_paths();
        for listing in discover_available(&paths) {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            let bar = theme.unavailable_selection_style().bg;
            assert_ne!(
                bar,
                Some(theme.overlay_bg),
                "theme {} would draw the unavailable cursor invisibly",
                listing.id
            );
            assert_ne!(
                bar,
                theme.selection_style().bg,
                "theme {} would draw an unavailable row as a pickable selection",
                listing.id
            );
        }
    }

    /// Focus you cannot see is not focus. Every overlay that frames a focusable
    /// field draws it through `overlay_field_border_style`, so the focused and
    /// unfocused presentations must actually DIFFER in every theme dux can
    /// load. Reading the render code cannot catch this class of bug: the naive
    /// `border_focused`/`overlay_border` pair looks correct and resolves to one
    /// colour, because `overlay_border` defaults to `border_focused`. Only
    /// comparing resolved styles finds it.
    #[test]
    fn the_overlay_field_focus_is_visible_in_every_loadable_theme() {
        let (_dir, paths) = scratch_paths();
        let listings = discover_available(&paths);
        assert!(
            listings.len() > 1,
            "expected the bundled theme plus built-ins, got {}",
            listings.len()
        );
        for listing in listings {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            let focused = theme.overlay_field_border_style(FocusState::Focused);
            let unfocused = theme.overlay_field_border_style(FocusState::Unfocused);
            assert_ne!(
                focused, unfocused,
                "theme {} renders a focused overlay field identically to an unfocused one \
                 (focused fg {:?} / unfocused fg {:?}); focus you cannot see is not focus",
                listing.id, focused.fg, unfocused.fg
            );
            // Not just the BOLD weight: the colours must differ too, so the cue
            // survives a terminal that renders bold as a font weight only (or
            // ignores it).
            assert_ne!(
                focused.fg, unfocused.fg,
                "theme {} distinguishes a focused overlay field by weight alone; \
                 a terminal that ignores BOLD would show no focus at all",
                listing.id
            );
        }
    }

    /// Snapshot of the original `Theme::default_dark()` palette, kept here as
    /// an oracle so the bundled dux-dark TOML can be verified field-for-field
    /// against the pre-Opaline behavior. One deliberate exception:
    /// `session_attention` was intentionally recolored from the historical
    /// yellow to cyan when the attention indicator moved to the accent color,
    /// so for that field the oracle tracks the current intended value, not the
    /// pre-Opaline one.
    fn default_dark_archived() -> Theme {
        Theme {
            icons: IconSet::Plain,
            // app_bg matches the historical overlay_bg shade so dark-terminal
            // dux-dark users see no perceptible change after the frame
            // pre-fill landed.
            app_bg: Color::Rgb(20, 20, 20),
            // text_fg matches the historical "default fg", pure white on
            // dark, so unstyled body text (project names, modal "Current:"
            // labels, etc.) renders identically to before for dux-dark.
            text_fg: Color::White,
            header_fg: Color::White,
            header_bg: Color::Rgb(30, 30, 30),
            header_label_fg: Color::Rgb(120, 120, 120),
            header_separator_fg: Color::Rgb(60, 60, 60),
            border_focused: Color::Cyan,
            border_normal: Color::Rgb(80, 80, 80),
            title_focused: Color::Cyan,
            title_normal: Color::Rgb(140, 140, 140),
            selection_fg: Color::Rgb(20, 20, 20),
            selection_bg: Color::Rgb(0, 229, 229),
            project_icon: Color::Rgb(100, 149, 237),
            project_missing_fg: Color::Rgb(180, 160, 80),
            // The standalone agent's identity tone: a soft slate blue from the
            // info family, quiet beside the state colors on the same line.
            standalone_location_fg: Color::Rgb(125, 150, 160),
            session_active: Color::Rgb(210, 210, 210),
            session_detached: Color::Yellow,
            session_exited: Color::Rgb(100, 100, 100),
            session_deleting: Color::Rgb(100, 100, 100),
            // Maps to `accent.primary`, so the bundled dux-dark theme resolves
            // it to the same cyan as `title_focused`/`border_focused`.
            session_attention: Color::Cyan,
            // Typing cue: a soft violet, deliberately distinct from the working
            // (green `session_working`), detached (yellow), and attention
            // (cyan) colors so the live states never blur together.
            session_typing: Color::Rgb(0xc5, 0x86, 0xe0),
            // Working cue: green, matching the web's `text-green-500`, distinct
            // from the neutral `session_active` so a streaming row reads as green
            // while an idle-active row stays neutral.
            session_working: Color::Rgb(0x22, 0xc5, 0x5e),
            status_info_fg: Color::Rgb(100, 100, 100),
            status_info_bg: Color::Rgb(25, 25, 25),
            status_busy_fg: Color::Yellow,
            status_busy_bg: Color::Rgb(40, 35, 15),
            status_error_fg: Color::Red,
            status_error_bg: Color::Rgb(50, 20, 20),
            diff_add: Color::Green,
            diff_remove: Color::Red,
            diff_hunk: Color::Magenta,
            diff_file_header: Color::White,
            file_status_fg: Color::Yellow,
            hint_key_fg: Color::Cyan,
            hint_bracket_fg: Color::DarkGray,
            hint_desc_fg: Color::Rgb(160, 160, 160),
            hint_dim_key_fg: Color::Rgb(80, 140, 160),
            hint_dim_bracket_fg: Color::Rgb(60, 60, 60),
            hint_dim_desc_fg: Color::Rgb(100, 100, 100),
            hint_bar_bg: Color::Rgb(25, 25, 25),
            overlay_border: Color::Cyan,
            overlay_border_refused: Color::Red,
            overlay_bg: Color::Rgb(20, 20, 20),
            pane_card_bg: Color::Rgb(20, 20, 20),
            overlay_dim_bg: Color::Rgb(10, 10, 10),
            prompt_cursor: Color::Cyan,
            provider_label_fg: Color::Rgb(100, 100, 100),
            branch_fg: Color::Cyan,
            terminal_hint_fg: Color::Rgb(80, 80, 80),
            scroll_indicator_fg: Color::Rgb(210, 210, 210),
            scroll_indicator_bg: Color::Rgb(55, 55, 55),
            warning_fg: Color::Yellow,
            success_fg: Color::Green,
            search_match_fg: Color::Yellow,
            button_active_fg: Color::White,
            button_confirm_border: Color::Cyan,
            button_danger_border: Color::Red,
            overlay_dim_fg: Color::DarkGray,
            diff_add_bg: Color::Rgb(20, 50, 20),
            diff_remove_bg: Color::Rgb(60, 20, 20),
            help_section_header_fg: Color::Cyan,
            input_cursor_fg: Color::Black,
            input_cursor_bg: Color::White,
            input_label_fg: Color::White,
            diff_binary_fg: Color::Yellow,
            diff_excluded_fg: Color::Rgb(140, 140, 140),
            diff_stat_add_fg: Color::Green,
            diff_stat_remove_fg: Color::Red,
            nudge_border: Color::Rgb(180, 150, 50),
            tip_pill_fg: Color::Rgb(180, 180, 180),
            tip_pill_bg: Color::Rgb(70, 50, 120),
            tip_text_fg: Color::Rgb(90, 90, 90),
            tip_highlight_fg: Color::Rgb(0, 120, 120),
            diff_line_number_fg: Color::Rgb(90, 90, 110),
            diff_line_number_sep: Color::Rgb(60, 60, 70),
            pr_open_bg: Color::Rgb(35, 134, 54),
            pr_merged_bg: Color::Rgb(130, 80, 223),
            pr_closed_bg: Color::Rgb(110, 54, 48),
            pr_draft_bg: Color::Rgb(110, 119, 129),
            pr_merged_label: Color::Rgb(170, 100, 220),
            pr_banner_fg: Color::White,
            pr_closed_label: Color::Rgb(140, 80, 80),
            pr_open_label: Color::Green,
            pr_draft_label: Color::Rgb(139, 148, 158),
            help_banner_fg: Color::Rgb(20, 20, 20),
            help_banner_bg: Color::Cyan,
            help_body_fg: Color::Rgb(180, 180, 180),
        }
    }

    /// Bundled dux-dark TOML must reproduce the original palette exactly,
    /// field for field. If a token in `assets/themes/dux-dark.toml` is
    /// retyped wrong, this test will pinpoint which one drifted.
    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one assertion per palette field, so a drifted token is named by its line"
    )]
    fn dux_dark_matches_original_palette() {
        let actual = load_from_str(DUX_DARK_TOML).expect("bundled dux-dark must parse");
        let expected = default_dark_archived();

        macro_rules! assert_field {
            ($field:ident) => {
                assert_eq!(
                    actual.$field,
                    expected.$field,
                    "field `{}` drifted: actual {:?} != expected {:?}",
                    stringify!($field),
                    actual.$field,
                    expected.$field
                );
            };
        }

        assert_field!(app_bg);
        assert_field!(text_fg);
        assert_field!(header_fg);
        assert_field!(header_bg);
        assert_field!(header_label_fg);
        assert_field!(header_separator_fg);
        assert_field!(border_focused);
        assert_field!(border_normal);
        assert_field!(title_focused);
        assert_field!(title_normal);
        assert_field!(selection_fg);
        assert_field!(selection_bg);
        assert_field!(project_icon);
        assert_field!(project_missing_fg);
        assert_field!(standalone_location_fg);
        assert_field!(session_active);
        assert_field!(session_detached);
        assert_field!(session_exited);
        assert_field!(session_deleting);
        assert_field!(session_attention);
        assert_field!(session_typing);
        assert_field!(session_working);
        assert_field!(status_info_fg);
        assert_field!(status_info_bg);
        assert_field!(status_busy_fg);
        assert_field!(status_busy_bg);
        assert_field!(status_error_fg);
        assert_field!(status_error_bg);
        assert_field!(diff_add);
        assert_field!(diff_remove);
        assert_field!(diff_hunk);
        assert_field!(diff_file_header);
        assert_field!(file_status_fg);
        assert_field!(hint_key_fg);
        assert_field!(hint_bracket_fg);
        assert_field!(hint_desc_fg);
        assert_field!(hint_dim_key_fg);
        assert_field!(hint_dim_bracket_fg);
        assert_field!(hint_dim_desc_fg);
        assert_field!(hint_bar_bg);
        assert_field!(overlay_border);
        assert_field!(overlay_border_refused);
        assert_field!(overlay_bg);
        assert_field!(pane_card_bg);
        assert_field!(overlay_dim_bg);
        assert_field!(prompt_cursor);
        assert_field!(provider_label_fg);
        assert_field!(branch_fg);
        assert_field!(terminal_hint_fg);
        assert_field!(scroll_indicator_fg);
        assert_field!(scroll_indicator_bg);
        assert_field!(warning_fg);
        assert_field!(success_fg);
        assert_field!(search_match_fg);
        assert_field!(button_active_fg);
        assert_field!(button_confirm_border);
        assert_field!(button_danger_border);
        assert_field!(overlay_dim_fg);
        assert_field!(diff_add_bg);
        assert_field!(diff_remove_bg);
        assert_field!(help_section_header_fg);
        assert_field!(input_cursor_fg);
        assert_field!(input_cursor_bg);
        assert_field!(input_label_fg);
        assert_field!(diff_binary_fg);
        assert_field!(diff_excluded_fg);
        assert_field!(diff_stat_add_fg);
        assert_field!(diff_stat_remove_fg);
        assert_field!(nudge_border);
        assert_field!(tip_pill_fg);
        assert_field!(tip_pill_bg);
        assert_field!(tip_text_fg);
        assert_field!(tip_highlight_fg);
        assert_field!(diff_line_number_fg);
        assert_field!(diff_line_number_sep);
        assert_field!(pr_open_bg);
        assert_field!(pr_merged_bg);
        assert_field!(pr_closed_bg);
        assert_field!(pr_draft_bg);
        assert_field!(pr_banner_fg);
        assert_field!(pr_merged_label);
        assert_field!(pr_closed_label);
        assert_field!(pr_open_label);
        assert_field!(pr_draft_label);
        assert_field!(help_banner_fg);
        assert_field!(help_banner_bg);
        assert_field!(help_body_fg);
    }

    /// The fallback path must always produce a valid Theme: it is what the
    /// app falls back to when the user's configured theme name is unknown.
    #[test]
    fn fallback_is_dux_dark() {
        let fallback = Theme::fallback();
        let archived = default_dark_archived();
        assert_eq!(fallback.border_focused, archived.border_focused);
        assert_eq!(fallback.header_bg, archived.header_bg);
        assert_eq!(fallback.diff_add, archived.diff_add);
        assert_eq!(fallback.app_bg, archived.app_bg);
    }

    /// An Opaline built-in (no `dux.*` tokens defined) should still produce a
    /// fully-populated Theme via the derivation registered in
    /// `register_dux_defaults`. This guards against the trap of `from_opaline`
    /// returning a sea of FALLBACK gray for non-dux themes.
    #[test]
    fn builtin_theme_loads_via_derivation() {
        let mut nord = opaline::load_by_name("nord").expect("nord built-in must exist");
        register_dux_defaults(&mut nord);
        let theme = Theme::from_opaline(&nord);
        // Nord's accent.primary is `nord8` (#88c0d0), distinctly not the
        // FALLBACK gray, so this is a real assertion that derivation worked.
        assert_ne!(theme.border_focused, Color::Rgb(128, 128, 128));
        assert_ne!(theme.title_focused, Color::Rgb(128, 128, 128));
    }

    #[test]
    fn pr_colors_default_to_github_palette_not_theme_semantics() {
        let theme = load_from_str(
            r##"
[meta]
name = "Loud Semantic Theme"
variant = "dark"

[palette]
base = "#010203"
text = "#111111"
muted = "#222222"
dim = "#333333"
panel = "#444444"
highlight = "#555555"
active = "#666666"
accent = "#123456"
accent_secondary = "#abcdef"
border = "#999999"
success = "#010101"
error = "#020202"
warning = "#030303"
info = "#040404"

[tokens]
"text.primary" = "text"
"text.muted" = "muted"
"text.dim" = "dim"
"bg.base" = "base"
"bg.panel" = "panel"
"bg.highlight" = "highlight"
"bg.active" = "active"
"accent.primary" = "accent"
"accent.secondary" = "accent_secondary"
"border.focused" = "border"
"border.unfocused" = "dim"
success = "success"
error = "error"
warning = "warning"
info = "info"
"##,
        )
        .expect("theme must parse");

        // Success-toned text (an OK line in the server log) reads in the
        // theme's own success color, not a borrowed diff color.
        assert_eq!(theme.success_fg, Color::Rgb(1, 1, 1));
        assert_eq!(theme.pr_open_bg, Color::Rgb(35, 134, 54));
        assert_eq!(theme.pr_merged_bg, Color::Rgb(130, 80, 223));
        assert_eq!(theme.pr_closed_bg, Color::Rgb(110, 54, 48));
        assert_eq!(theme.pr_banner_fg, Color::White);
        assert_eq!(theme.pr_open_label, Color::Green);
        assert_eq!(theme.pr_merged_label, Color::Rgb(170, 100, 220));
        assert_eq!(theme.pr_closed_label, Color::Rgb(140, 80, 80));
        assert_eq!(theme.pr_draft_bg, Color::Rgb(110, 119, 129));
        assert_eq!(theme.pr_draft_label, Color::Rgb(139, 148, 158));

        assert_ne!(theme.pr_open_bg, Color::Rgb(1, 1, 1));
        assert_ne!(theme.pr_merged_bg, Color::Rgb(171, 205, 239));
        assert_ne!(theme.pr_closed_bg, Color::Rgb(2, 2, 2));
    }

    #[test]
    fn explicit_pr_theme_tokens_override_github_defaults() {
        let theme = load_from_str(
            r##"
[meta]
name = "Custom PR Theme"
variant = "dark"

[tokens]
"dux.pr_open_bg" = "#010203"
"dux.pr_merged_bg" = "#040506"
"dux.pr_closed_bg" = "#070809"
"dux.pr_banner_fg" = "#101112"
"dux.pr_open_label" = "#131415"
"dux.pr_merged_label" = "#161718"
"dux.pr_closed_label" = "#192021"
"dux.pr_draft_bg" = "#222324"
"dux.pr_draft_label" = "#252627"
"##,
        )
        .expect("theme must parse");

        assert_eq!(theme.pr_open_bg, Color::Rgb(1, 2, 3));
        assert_eq!(theme.pr_merged_bg, Color::Rgb(4, 5, 6));
        assert_eq!(theme.pr_closed_bg, Color::Rgb(7, 8, 9));
        assert_eq!(theme.pr_banner_fg, Color::Rgb(16, 17, 18));
        assert_eq!(theme.pr_open_label, Color::Rgb(19, 20, 21));
        assert_eq!(theme.pr_merged_label, Color::Rgb(22, 23, 24));
        assert_eq!(theme.pr_closed_label, Color::Rgb(25, 32, 33));
        assert_eq!(theme.pr_draft_bg, Color::Rgb(34, 35, 36));
        assert_eq!(theme.pr_draft_label, Color::Rgb(37, 38, 39));
    }

    /// The bundled dux-dark theme's attention color must stay consistent with
    /// its own accent (the same cyan as the focused title) and distinct from
    /// the warning/amber semantic. Note: dux-dark sets `dux.session_attention`
    /// explicitly in its TOML, so this guards the shipped theme's consistency;
    /// the default accent.primary derivation path is exercised by the `nord`
    /// test below, which has no explicit dux.* tokens.
    #[test]
    fn dux_dark_attention_resolves_to_accent_not_warning() {
        let theme = load_from_str(DUX_DARK_TOML).expect("bundled dux-dark must parse");
        assert_eq!(theme.session_attention, theme.title_focused);
        assert_ne!(theme.session_attention, theme.warning_fg);
    }

    /// The bundled dux-dark theme's typing color must be present and visually
    /// distinct from the other live-state colors (working/active, detached, and
    /// attention). A generic Opaline built-in must also derive a non-fallback
    /// typing color from its secondary accent rather than collapsing to gray.
    #[test]
    fn session_typing_is_present_and_distinct_on_every_theme() {
        let dux_dark = load_from_str(DUX_DARK_TOML).expect("bundled dux-dark must parse");
        assert_eq!(dux_dark.session_typing, Color::Rgb(0xc5, 0x86, 0xe0));
        assert_ne!(dux_dark.session_typing, dux_dark.session_active);
        assert_ne!(dux_dark.session_typing, dux_dark.session_detached);
        assert_ne!(dux_dark.session_typing, dux_dark.session_attention);

        // The working cue is green and distinct from the neutral active color and
        // from the other live-state colors, so a streaming row stands out.
        assert_eq!(dux_dark.session_working, Color::Rgb(0x22, 0xc5, 0x5e));
        assert_ne!(dux_dark.session_working, dux_dark.session_active);
        assert_ne!(dux_dark.session_working, dux_dark.session_detached);
        assert_ne!(dux_dark.session_working, dux_dark.session_typing);
        assert_ne!(dux_dark.session_working, dux_dark.session_attention);

        let mut nord = opaline::load_by_name("nord").expect("nord built-in must exist");
        register_dux_defaults(&mut nord);
        let nord = Theme::from_opaline(&nord);
        // Derived from Nord's accent.secondary, not the FALLBACK gray.
        assert_ne!(nord.session_typing, Color::Rgb(128, 128, 128));
    }

    /// A pane card sits on the pane's own surface unless the theme says
    /// otherwise: `dux.pane_card_bg` follows `dux.app_bg` (the theme's own, when
    /// it sets one, not merely `bg.base`), never the modal surface, and a theme
    /// that sets the token gets exactly what it set.
    #[test]
    fn the_pane_card_surface_follows_the_app_surface_unless_a_theme_sets_it() {
        // flexoki_dark is a theme whose modal surface differs from its base, so
        // there the default is a real choice rather than a coincidence.
        let mut flexoki = opaline::load_by_name("flexoki-dark").expect("flexoki-dark built-in");
        register_dux_defaults(&mut flexoki);
        let flexoki = Theme::from_opaline(&flexoki);
        assert_ne!(flexoki.overlay_bg, flexoki.app_bg);
        assert_eq!(flexoki.pane_card_bg, flexoki.app_bg);

        let app_bg_only = DUX_DARK_TOML.replace(
            "\"dux.app_bg\"               = \"#141414\"",
            "\"dux.app_bg\"               = \"#202530\"",
        );
        assert_ne!(app_bg_only, DUX_DARK_TOML, "the replacement must land");
        let theme = load_from_str(&app_bg_only).expect("parses");
        assert_eq!(theme.pane_card_bg, Color::Rgb(0x20, 0x25, 0x30));

        let overridden = DUX_DARK_TOML.replace(
            "[tokens]\n",
            "[tokens]\n\"dux.pane_card_bg\" = \"#334455\"\n",
        );
        assert_ne!(overridden, DUX_DARK_TOML, "the replacement must land");
        let theme = load_from_str(&overridden).expect("parses");
        assert_eq!(theme.pane_card_bg, Color::Rgb(0x33, 0x44, 0x55));
        assert_eq!(theme.app_bg, Color::Rgb(20, 20, 20));
    }

    /// The standalone agent's identity tone must resolve in every theme dux can
    /// actually load: the bundled dux-dark defines the token explicitly, and
    /// every built-in derives it from its own info hue rather than falling back
    /// to the FALLBACK gray of a missing token. Identity you cannot resolve is
    /// a row that silently loses its "lives in your folder" cue.
    #[test]
    fn the_standalone_location_tone_resolves_in_every_loadable_theme() {
        let dux_dark = load_from_str(DUX_DARK_TOML).expect("bundled dux-dark must parse");
        assert_eq!(dux_dark.standalone_location_fg, Color::Rgb(125, 150, 160));

        let (_dir, paths) = scratch_paths();
        let listings = discover_available(&paths);
        assert!(
            listings.len() > 1,
            "expected the bundled theme plus built-ins, got {}",
            listings.len()
        );
        for listing in listings {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            assert_ne!(
                theme.standalone_location_fg,
                Color::Rgb(128, 128, 128),
                "theme {} left the standalone location tone at the FALLBACK gray",
                listing.id
            );
        }
    }

    /// The working word has to actually pulse in every theme dux can load, not
    /// just in the ones whose working color happens to be an off-palette RGB.
    /// A theme whose token lands on one of the nine canonical values collapses
    /// to a NAMED ANSI color on the way in, and a named color has no channels
    /// to blend, so the word silently stood still there. This walks every
    /// loadable theme and asserts the floor shade really differs from the full
    /// one.
    #[test]
    fn the_working_word_pulses_in_every_loadable_theme() {
        let (_dir, paths) = scratch_paths();
        let listings = discover_available(&paths);
        assert!(listings.len() > 1, "expected more than one loadable theme");
        for listing in listings {
            let theme = load(&listing.id, &paths)
                .unwrap_or_else(|err| panic!("theme {} failed to load: {err}", listing.id));
            let full = working_word_color(theme.session_working, theme.provider_label_fg, 0);
            let floor = working_word_color(theme.session_working, theme.provider_label_fg, 2);
            assert_eq!(
                full, theme.session_working,
                "theme {} moved the resting shade off its own working token",
                listing.id
            );
            assert_ne!(
                floor, full,
                "theme {} renders a working word that never dims (working token {:?})",
                listing.id, theme.session_working
            );
        }
    }

    /// A generic Opaline built-in (no `dux.*` tokens defined) should derive
    /// its attention color from the theme's own accent, not the warning
    /// semantic, via the default-token derivation in `register_dux_defaults`.
    #[test]
    fn builtin_theme_attention_derives_from_accent_not_warning() {
        let mut nord = opaline::load_by_name("nord").expect("nord built-in must exist");
        register_dux_defaults(&mut nord);
        let theme = Theme::from_opaline(&nord);
        // Nord's accent.primary is `nord8` (#88c0d0).
        assert_eq!(theme.session_attention, theme.title_focused);
        assert_ne!(theme.session_attention, theme.warning_fg);
    }

    /// A theme that explicitly sets `dux.session_attention` keeps its own
    /// value; the default-token derivation must never override an explicit
    /// theme token. This is the back-compat guard for the accent repoint.
    #[test]
    fn explicit_session_attention_token_overrides_accent_default() {
        let theme = load_from_str(
            r##"
[meta]
name = "Explicit Attention Theme"
variant = "dark"

[palette]
base = "#010203"
text = "#111111"
muted = "#222222"
dim = "#333333"
panel = "#444444"
highlight = "#555555"
active = "#666666"
accent = "#123456"
accent_secondary = "#abcdef"
border = "#999999"
success = "#010101"
error = "#020202"
warning = "#030303"
info = "#040404"

[tokens]
"text.primary" = "text"
"text.muted" = "muted"
"text.dim" = "dim"
"bg.base" = "base"
"bg.panel" = "panel"
"bg.highlight" = "highlight"
"bg.active" = "active"
"accent.primary" = "accent"
"accent.secondary" = "accent_secondary"
"border.focused" = "border"
"border.unfocused" = "dim"
success = "success"
error = "error"
warning = "warning"
info = "info"
"dux.session_attention" = "#abcdef"
"##,
        )
        .expect("theme must parse");

        assert_eq!(theme.session_attention, Color::Rgb(0xab, 0xcd, 0xef));
        assert_ne!(theme.session_attention, theme.title_focused);
        assert_ne!(theme.session_attention, theme.warning_fg);
    }

    fn scratch_paths() -> (tempfile::TempDir, DuxPaths) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        let paths = DuxPaths {
            config_path: root.join("config.toml"),
            sessions_db_path: root.join("sessions.sqlite3"),
            worktrees_root: root.join("worktrees"),
            lock_path: root.join("dux.lock"),
            socket_path: root.join("dux.sock"),
            root,
        };
        (tmp, paths)
    }

    /// WCAG relative luminance of a color with defined channels.
    fn relative_luminance(color: Color) -> f64 {
        let (r, g, b) = blendable_rgb(color)
            .unwrap_or_else(|| panic!("{color:?} has no RGB behind it to measure"));
        let linear = |channel: u8| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    /// WCAG contrast ratio between two colors, 1.0 to 21.0, order-free.
    fn contrast(a: Color, b: Color) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// The name chip is the dialog body's own two colors swapped, in every
    /// theme dux can load, never bold, and it stands off the dialog surface
    /// far enough to read as a chip rather than melting into the modal.
    #[test]
    fn every_loadable_theme_draws_the_name_chip_as_the_dialog_body_colors_swapped() {
        let (_tmp, paths) = scratch_paths();
        let listings = discover_available(&paths);
        assert!(
            listings.len() > 1,
            "expected the bundled theme plus built-ins"
        );
        for listing in &listings {
            let id = &listing.id;
            let theme =
                load(id, &paths).unwrap_or_else(|err| panic!("theme {id} failed to load: {err}"));
            let chip = theme.name_style();
            let (fg, bg) = (
                chip.fg.expect("the chip names its text color"),
                chip.bg.expect("the chip names its background"),
            );
            assert_eq!(
                (fg, bg),
                (theme.overlay_bg, theme.text_fg),
                "theme {id}: the design draws a chip in the dialog body's colors swapped"
            );
            assert_ne!(
                bg, theme.overlay_bg,
                "theme {id} draws the name chip invisibly on the modal surface"
            );
            assert!(
                contrast(bg, theme.overlay_bg) >= 3.0,
                "theme {id}: the chip stands off the dialog surface by only {:.2}:1",
                contrast(bg, theme.overlay_bg)
            );
            assert!(
                !chip.add_modifier.contains(Modifier::BOLD),
                "theme {id}: a chip is never bold"
            );
        }
    }

    /// A keycap among dimmed words is dimmed as a name chip there is: the
    /// letters carry the dim, the ends do not, and the fill is the chip's.
    #[test]
    fn a_keycap_in_dimmed_words_is_dimmed_like_a_chip_in_them() {
        let (_tmp, paths) = scratch_paths();
        let mut theme = load_or_fallback("default", &paths).0;
        theme.icons = IconSet::Nerd;
        let words = Style::default().add_modifier(Modifier::DIM);
        let chip = theme.name_style_in(words);
        let keycap = theme.dim_key_badge_in("x", words);
        assert!(keycap[1].style.add_modifier.contains(Modifier::DIM));
        assert_eq!(keycap[1].style.bg, chip.bg);
        assert!(!keycap[0].style.add_modifier.contains(Modifier::DIM));
    }

    /// A name inside quiet or dimmed words fades with them: its background is
    /// fainter on the dialog surface than a chip in full-strength words, yet
    /// still stands off it, and its letters stay readable on it, in every theme.
    #[test]
    fn every_loadable_theme_fades_a_chip_inside_quiet_or_dimmed_words() {
        let (_tmp, paths) = scratch_paths();
        for listing in &discover_available(&paths) {
            let id = &listing.id;
            let theme =
                load(id, &paths).unwrap_or_else(|err| panic!("theme {id} failed to load: {err}"));
            let full = theme
                .name_style()
                .bg
                .expect("the chip names its background");
            let surface = theme.overlay_bg;
            let quiet_words = [
                ("hint", Style::default().fg(theme.hint_desc_fg)),
                ("dim hint", Style::default().fg(theme.hint_dim_desc_fg)),
                ("tip", Style::default().fg(theme.tip_text_fg)),
                ("info status", Style::default().fg(theme.status_info_fg)),
                ("dimmed", Style::default().add_modifier(Modifier::DIM)),
                (
                    "dimmed hint",
                    Style::default()
                        .fg(theme.hint_dim_desc_fg)
                        .add_modifier(Modifier::DIM),
                ),
            ];
            for (what, words) in quiet_words {
                let spans = crate::app::components::prose_spans(
                    &dux_core::prose::Prose::new().text("in ").name("feat/login"),
                    words,
                    &theme,
                );
                let chip = spans[1].style;
                assert!(is_name_chip(chip), "theme {id}, {what}: still a chip");
                let (fg, bg) = (chip.fg.expect("chip fg"), chip.bg.expect("chip bg"));
                assert!(
                    contrast(bg, surface) < contrast(full, surface),
                    "theme {id}, {what}: the chip is as loud as one in full-strength words"
                );
                assert!(
                    contrast(bg, surface) >= 1.5,
                    "theme {id}, {what}: the chip melts into the surface ({:.2}:1)",
                    contrast(bg, surface)
                );
                assert!(
                    contrast(fg, bg) >= 1.5,
                    "theme {id}, {what}: the chip's letters vanish ({:.2}:1)",
                    contrast(fg, bg)
                );
                assert_eq!(
                    chip.add_modifier.contains(Modifier::DIM),
                    words.add_modifier.contains(Modifier::DIM),
                    "theme {id}, {what}: the chip's letters carry the words' dim"
                );
            }
            let full_words = [
                Style::default(),
                Style::default().fg(theme.text_fg),
                Style::default().fg(theme.warning_fg),
                Style::default().add_modifier(Modifier::BOLD),
            ];
            for words in full_words {
                let spans = crate::app::components::prose_spans(
                    &dux_core::prose::Prose::new().text("in ").name("feat/login"),
                    words,
                    &theme,
                );
                assert_eq!(
                    spans[1].style,
                    theme.name_style(),
                    "theme {id}: a chip in {words:?} looks as it always has"
                );
            }
        }
    }

    /// The flip's status screen draws QR codes in the theme's body text on its
    /// background. A phone reads them only if the two stand apart, and only if
    /// the darker of the two is drawn as the dark modules, in every theme.
    #[test]
    fn every_loadable_theme_can_draw_a_readable_qr_code() {
        let (_tmp, paths) = scratch_paths();
        for listing in &discover_available(&paths) {
            let id = &listing.id;
            let theme =
                load(id, &paths).unwrap_or_else(|err| panic!("theme {id} failed to load: {err}"));
            if blendable_rgb(theme.app_bg).is_none() || blendable_rgb(theme.text_fg).is_none() {
                continue;
            }
            assert!(
                contrast(theme.app_bg, theme.text_fg) >= 3.0,
                "theme {id}: a QR code in its text on its background has only {:.2}:1",
                contrast(theme.app_bg, theme.text_fg)
            );
            assert_eq!(
                theme.background_is_lighter_than_text(),
                relative_luminance(theme.app_bg) > relative_luminance(theme.text_fg),
                "theme {id}: the polarity must follow which color is darker"
            );
        }
    }

    /// A chip is recognised by a marker in its style, not by its colors: the
    /// chip colors are two ordinary theme colors, and a span that merely
    /// happens to be painted in them (a caret, a highlight) is not a name.
    #[test]
    fn the_name_chip_is_identified_by_its_marker_not_its_colors() {
        let theme = Theme::default_dark();
        assert!(is_name_chip(theme.name_style()));
        let same_colors = Style::default().fg(theme.overlay_bg).bg(theme.text_fg);
        assert!(!is_name_chip(same_colors));
        // A caller that restyles a chip (dims it, recolors it) still has a chip.
        let patched = theme
            .name_style()
            .patch(Style::default().fg(Color::Red).bg(Color::Blue));
        assert!(is_name_chip(patched));
    }

    /// The marker never changes what a chip looks like: painted into a cell it
    /// leaves exactly the chip colors and no modifier at all.
    #[test]
    fn the_name_chip_marker_paints_nothing() {
        let theme = Theme::default_dark();
        let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 3, 1));
        buf.set_string(0, 0, "abc", theme.name_style());
        let cell = &buf[(1, 0)];
        assert_eq!((cell.fg, cell.bg), (theme.overlay_bg, theme.text_fg));
        assert!(cell.modifier.is_empty(), "{:?}", cell.modifier);
    }
}
