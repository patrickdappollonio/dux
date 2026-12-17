//! The input debugger's own raw reader and its log entries: while it is open it
//! reads the host's bytes itself, so it shows what the terminal really sent.

use std::fmt::Write as _;
use std::os::fd::BorrowedFd;
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::Local;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::PressPlace;
use super::components::ellipsis::pad_to_width;
use super::components::wrap_lines::display_width;
use super::mouse_events::wheel_lines;
use super::raw_forward::ESC_AMBIGUITY_TIMEOUT;
use super::{App, OverlayMouseLayout, PromptState, VisualRow, build_visual_rows};
use crate::host_keys::Host;
use crate::keybindings::{Action, BindingScope};
use crate::numeric::usize_to_u16_wrapping;
use crate::raw_input::{
    BRACKET_PASTE_END, BRACKET_PASTE_START, ParsedSequence, UNFINISHED_PASTE_WAIT,
};
use crate::theme::Theme;

/// How the time at the start of a row is written.
const DEBUG_TIME_FORMAT: &str = "%H:%M:%S%.3f";

/// The blank that stands where a key row has its time, exactly as wide as
/// [`DEBUG_TIME_FORMAT`], so the columns line up.
const BYTES_ROW_GUTTER: &str = "            ";

/// How wide the column naming what a row is ("Key", "Bytes", "Mouse") is.
const WHAT_COLUMN_WIDTH: usize = 6;

/// The key row's label column at least: 26 cells is the hex of a 9-byte key, so
/// ordinary keys line up; a wider label or hex widens both rows of the entry.
pub(super) const LABEL_COLUMN_WIDTH: usize = 26;

/// What the bytes row says for a key crossterm decoded before the debugger
/// could read the bytes itself.
const BYTES_NOT_SEEN: &str = "(bytes not seen)";

/// What the key row says for a sequence that is no key dux can read.
const CANNOT_READ: &str = "dux cannot read this key";

/// A bracketed paste still arriving through the debugger's reader.
#[derive(Debug)]
struct DebugPaste {
    /// Content bytes so far.
    len: usize,
    /// When the last content byte arrived.
    last: Instant,
}

/// The input debugger's raw reader: its own splitter and paste, kept apart from
/// the forwarding path's so neither leaks into the other.
#[derive(Debug, Default)]
pub(crate) struct DebugRawInput {
    parser: crate::raw_input::RawInputParser,
    paste: Option<DebugPaste>,
    /// Whether the debugger has taken the bytes the other readers left unread.
    reading: bool,
}

impl DebugRawInput {
    /// Whether the splitter holds the start of a sequence.
    #[cfg(test)]
    pub(super) fn holds_partial_sequence(&self) -> bool {
        !self.parser.pending().is_empty()
    }

    /// The start of a sequence the splitter holds, which it lets go of.
    pub(super) fn take_partial_sequence(&mut self) -> Vec<u8> {
        let partial = self.parser.pending().to_vec();
        self.parser.replace_pending(&[]);
        partial
    }

    /// Split `bytes` into sequences: empty input releases a lone Escape or
    /// introducer after the ambiguity timeout, two Escapes become Alt-Esc, and
    /// inside a bracketed paste nothing is released.
    fn split(&mut self, bytes: &[u8]) -> Vec<ParsedSequence> {
        let mut sequences = self.parser.feed_sequences(bytes);
        if bytes.is_empty() && !self.parser.in_bracket_paste() {
            sequences.extend(self.parser.resolve_pending_esc());
            if is_lone_introducer(self.parser.pending()) {
                let held = self.parser.pending().to_vec();
                self.parser.replace_pending(&[]);
                sequences.push(ParsedSequence {
                    bytes: held,
                    in_bracket_paste: self.parser.in_bracket_paste(),
                });
            }
        }
        let mut merged = Vec::with_capacity(sequences.len());
        let mut sequences = sequences.into_iter().peekable();
        while let Some(mut sequence) = sequences.next() {
            if sequence.bytes == [0x1b] {
                match sequences.peek() {
                    Some(next) if next.bytes == [0x1b] => {
                        sequences.next();
                        sequence.bytes.push(0x1b);
                    }
                    None if self.parser.pending() == [0x1b] && !self.parser.in_bracket_paste() => {
                        if bytes.is_empty() {
                            self.parser.replace_pending(&[]);
                            sequence.bytes.push(0x1b);
                        } else {
                            self.parser.replace_pending(ESCAPE_PAIR);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            merged.push(sequence);
        }
        merged
    }
}

/// What a debugger row starts with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowStart {
    /// The time it was logged: the first row of an entry.
    Now,
    /// The blank under that time: a key's bytes row.
    Gutter,
}

/// How a paste ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PasteEnd {
    /// Its end marker arrived.
    Marker,
    /// It stopped arriving before its end marker did.
    Abandoned,
}

/// Whether `line` is the bytes row under a key row, rather than the start of
/// an entry.
pub(super) fn is_bytes_row(line: &Line<'_>) -> bool {
    line.spans
        .first()
        .is_some_and(|span| span.content == BYTES_ROW_GUTTER)
}

/// The start every debugger row shares: the time (or, for a bytes row, the
/// blank that stands for it), then what the row is.
pub(super) fn debug_row_prefix(
    theme: &Theme,
    what: &'static str,
    start: RowStart,
) -> Vec<Span<'static>> {
    let time = match start {
        RowStart::Now => Span::styled(
            Local::now().format(DEBUG_TIME_FORMAT).to_string(),
            Style::default().add_modifier(Modifier::DIM),
        ),
        RowStart::Gutter => Span::raw(BYTES_ROW_GUTTER),
    };
    vec![
        time,
        Span::raw(" │ "),
        Span::styled(
            pad_to_width(what, WHAT_COLUMN_WIDTH),
            Style::default().fg(theme.help_section_header_fg),
        ),
        Span::raw(" │ "),
    ]
}

/// Whether `pending` is a lone `ESC [` or `ESC O`: Alt-[ or Alt-Shift-O as a
/// classic terminal sends them, or the start of a longer sequence that never
/// came.
fn is_lone_introducer(pending: &[u8]) -> bool {
    pending == b"\x1b[" || pending == b"\x1bO"
}

/// Two Escapes held at the end of a read: Alt-Esc once the ambiguity timeout
/// passes, or an Escape and the start of the next key if more arrives.
const ESCAPE_PAIR: &[u8] = b"\x1b\x1b";

/// `bytes` in hex, one pair per byte.
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `\u{..}` for a character that draws as nothing (a control, format or
/// zero-width character), `None` for a character that draws as itself.
fn escape_invisible(ch: char) -> Option<String> {
    let invisible = ch.is_control() || display_width(ch.encode_utf8(&mut [0; 4])) == 0;
    invisible.then(|| format!("\\u{{{:x}}}", u32::from(ch)))
}

/// A key label with every character that would draw as nothing written as its
/// code point, so a key whose code point is a control character still shows.
fn escape_label(label: &str) -> String {
    label
        .chars()
        .map(|ch| escape_invisible(ch).unwrap_or_else(|| ch.to_string()))
        .collect()
}

/// `bytes` in caret notation, as `cat -v` shows them, with other invisible
/// characters in `\u{..}` and a byte that is not UTF-8 as `\xNN`.
fn caret(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.utf8_chunks() {
        for ch in chunk.valid().chars() {
            match u8::try_from(u32::from(ch)) {
                Ok(byte @ 0x00..=0x1f) => {
                    out.push('^');
                    out.push(char::from(byte + 0x40));
                }
                Ok(0x7f) => out.push_str("^?"),
                _ => match escape_invisible(ch) {
                    Some(escaped) => out.push_str(&escaped),
                    None => out.push(ch),
                },
            }
        }
        for byte in chunk.invalid() {
            let _ = write!(out, "\\x{byte:02x}");
        }
    }
    out
}

/// What the key row says about a key beyond its label: the kind, then what the
/// label leaves out (Hyper, Meta, and the lock states).
fn key_details(key: &KeyEvent) -> String {
    let kind = match key.kind {
        KeyEventKind::Press => "press",
        KeyEventKind::Repeat => "repeat",
        KeyEventKind::Release => "release",
    };
    let mut details = vec![kind];
    if key.modifiers.contains(KeyModifiers::HYPER) {
        details.push("Hyper");
    }
    if key.modifiers.contains(KeyModifiers::META) {
        details.push("Meta");
    }
    if key.state.contains(KeyEventState::CAPS_LOCK) {
        details.push("Caps Lock");
    }
    if key.state.contains(KeyEventState::NUM_LOCK) {
        details.push("Num Lock");
    }
    details.join(", ")
}

/// The extra sentence for xterm's modifyOtherKeys format (`CSI 27 ; m ; code ~`),
/// which tmux sends unless told otherwise; tmux is named only when verified.
fn undecodable_hint(seq: &[u8], host: Host) -> Option<&'static str> {
    if !(seq.starts_with(b"\x1b[27;") && seq.ends_with(b"~")) {
        return None;
    }
    Some(match host {
        Host::Tmux => {
            "tmux sent this in its xterm format, which dux cannot read; with tmux 3.5 or newer, \
             set -s extended-keys-format csi-u"
        }
        Host::Terminal => {
            "this is xterm's modifyOtherKeys format, which dux cannot read; if it came through \
             tmux 3.5 or newer, set -s extended-keys-format csi-u there"
        }
    })
}
/// The most lines the input debugger keeps; older ones scroll away for good.
pub(super) const DEBUG_INPUT_MAX_LINES: usize = 1_000;

/// Drop the input debugger's oldest lines past [`DEBUG_INPUT_MAX_LINES`] and
/// return the scroll offset that pins its newest line; an orphaned bytes row goes too.
pub(super) fn trim_debug_input_lines(lines: &mut Vec<Line<'static>>) -> u16 {
    let mut excess = lines.len().saturating_sub(DEBUG_INPUT_MAX_LINES);
    if excess > 0 {
        excess += lines[excess..]
            .iter()
            .take_while(|line| super::debug_input::is_bytes_row(line))
            .count();
    }
    lines.drain(..excess);
    u16::try_from(lines.len()).unwrap_or(u16::MAX)
}

impl App {
    /// One poll of the debugger's own reader, run instead of either input path
    /// while it is open; the first poll reads what the reader left unread first.
    pub(super) fn poll_debug_raw_input(&mut self, fd: BorrowedFd<'_>) -> Result<bool> {
        if !self.debug_raw_input.reading {
            self.debug_raw_input = DebugRawInput {
                reading: true,
                ..DebugRawInput::default()
            };
            let held = self.terminal_input.take_bytes();
            if !held.is_empty() {
                self.mark_frame_dirty();
                if self.record_debug_input_bytes(&held) {
                    return Ok(true);
                }
                if !self.input_debugger_open() {
                    return Ok(false);
                }
            }
        }

        // The same capped wait as the forwarding poll: this loop is the
        // background web server's engine servicer too.
        let mut buf = [0u8; 4096];
        let poll_ms = 100u64.min(self.max_poll_ms());
        let wait = self.input_wait(Instant::now(), Duration::from_millis(poll_ms));
        if !self.wait_for_terminal(fd, wait)? {
            return self.resolve_pending_debug_esc(fd, &mut buf);
        }
        let n = self.read_terminal(fd, &mut buf)?;
        if n == 0 {
            return Ok(false);
        }
        self.mark_frame_dirty();
        if self.record_debug_input_bytes(&buf[..n]) {
            return Ok(true);
        }

        // Keep reading what is already there for one frame, so a paste is
        // counted whole before the next draw.
        let drain_deadline = Instant::now() + Duration::from_millis(16);
        while Instant::now() < drain_deadline && self.input_debugger_open() {
            if !self.wait_for_terminal(fd, Duration::ZERO)? {
                break;
            }
            let n = self.read_terminal(fd, &mut buf)?;
            if n == 0 {
                break;
            }
            if self.record_debug_input_bytes(&buf[..n]) {
                return Ok(true);
            }
        }
        self.resolve_pending_debug_esc(fd, &mut buf)
    }

    /// End the debugger's reader: its unfinished sequence is left for the
    /// next reader, and a paste it was counting ends unlogged.
    pub(super) fn end_debug_raw_input(&mut self) {
        let partial = self.debug_raw_input.take_partial_sequence();
        self.terminal_input.give_back(&partial);
        self.debug_raw_input = DebugRawInput::default();
    }

    /// End the debugger's reader when something other than a key it read closed
    /// it: a held key start and the rest of a paste are dropped.
    pub(super) fn end_debug_raw_input_cut_off(&mut self) {
        if !self.debug_raw_input.reading {
            return;
        }
        let in_paste = self.debug_raw_input.parser.in_bracket_paste();
        let held = self.debug_raw_input.take_partial_sequence();
        if in_paste {
            self.cut_paste_off(&held);
        } else {
            self.cut_key_start_off(&held);
        }
        self.debug_raw_input = DebugRawInput::default();
    }

    /// Finish a paste whose end never came, then resolve a pending lone Escape, a
    /// pair, or an introducer into the debugger; returns whether the app should exit.
    fn resolve_pending_debug_esc(
        &mut self,
        fd: BorrowedFd<'_>,
        buf: &mut [u8; 4096],
    ) -> Result<bool> {
        if !self.input_debugger_open() {
            return Ok(false);
        }
        if let Some(exit) = self.expire_unfinished_debug_paste() {
            return Ok(exit);
        }
        let parser = &mut self.debug_raw_input.parser;
        parser.expire_held_host_reply(Instant::now());
        let resolves = parser.pending_resolves_on_timeout()
            || parser.pending() == ESCAPE_PAIR
            || is_lone_introducer(parser.pending());
        if parser.in_bracket_paste() || !resolves {
            return Ok(false);
        }
        std::thread::sleep(ESC_AMBIGUITY_TIMEOUT);
        if self.wait_for_terminal(fd, Duration::ZERO)? {
            let n = self.read_terminal(fd, buf)?;
            if n != 0 {
                return Ok(self.record_debug_input_bytes(&buf[..n]));
            }
        }
        Ok(self.record_debug_input_bytes(&[]))
    }

    /// Finish a paste that has waited [`UNFINISHED_PASTE_WAIT`] and log it as one
    /// whose end never came; `None` when no paste has waited that long.
    fn expire_unfinished_debug_paste(&mut self) -> Option<bool> {
        let mut paste = self
            .debug_raw_input
            .paste
            .take_if(|paste| paste.last.elapsed() >= UNFINISHED_PASTE_WAIT)?;
        let parser = &mut self.debug_raw_input.parser;
        paste.len += parser.pending().len();
        parser.clear();
        Some(self.finish_debug_paste(paste.len, PasteEnd::Abandoned))
    }

    /// Split raw input with the debugger's own splitter and hand each sequence to
    /// the open paste or the debugger; bytes after a closing sequence go back unread.
    pub(super) fn record_debug_input_bytes(&mut self, bytes: &[u8]) -> bool {
        let sequences = self.debug_raw_input.split(bytes);
        let mut sequences = sequences.into_iter();
        while let Some(sequence) = sequences.next() {
            let seq = sequence.bytes.as_slice();
            let exit = if self.debug_raw_input.paste.is_some() {
                self.feed_debug_paste(seq)
            } else {
                self.record_debug_sequence(seq)
            };
            if exit {
                return true;
            }
            if !self.input_debugger_open() {
                let rest: Vec<u8> = sequences.flat_map(|sequence| sequence.bytes).collect();
                self.end_debug_raw_input();
                self.terminal_input.give_back(&rest);
                return false;
            }
        }
        false
    }

    /// Record one raw sequence: a paste start opens a paste, a mouse or focus
    /// report is applied, a device report is ignored, and an unmodified Escape closes.
    fn record_debug_sequence(&mut self, seq: &[u8]) -> bool {
        if seq == BRACKET_PASTE_START {
            self.open_debug_paste();
            return false;
        }
        if let Some(mouse) = crate::raw_input::parse_sgr_mouse(seq) {
            return self.handle_mouse(mouse);
        }
        if let Some(gained) = crate::raw_input::parse_focus_event(seq) {
            let row =
                self.debug_event_row("Focus", if gained { "Focus gained" } else { "Focus lost" });
            self.push_debug_rows(vec![row]);
            return self.handle_terminal_event(if gained {
                Event::FocusGained
            } else {
                Event::FocusLost
            });
        }
        if crate::raw_input::is_device_report(seq) {
            return false;
        }
        if let Some(key) = crate::key_decode::decode_key(seq) {
            self.record_debug_key(key, Some(seq));
        } else {
            let rows = self.debug_undecodable_rows(seq);
            self.push_debug_rows(rows);
        }
        false
    }

    /// Start counting a paste.
    fn open_debug_paste(&mut self) {
        self.debug_raw_input.paste = Some(DebugPaste {
            len: 0,
            last: Instant::now(),
        });
    }

    /// One sequence inside an open paste: its end marker finishes the paste,
    /// anything else is content. Returns whether the app should exit.
    fn feed_debug_paste(&mut self, seq: &[u8]) -> bool {
        if seq == BRACKET_PASTE_END {
            return match self.debug_raw_input.paste.take() {
                Some(paste) => self.finish_debug_paste(paste.len, PasteEnd::Marker),
                None => false,
            };
        }
        if let Some(paste) = self.debug_raw_input.paste.as_mut() {
            paste.len += seq.len();
            paste.last = Instant::now();
        }
        false
    }

    /// Log a paste that is over, because its end marker came or because it
    /// stopped arriving. Returns whether the app should exit.
    fn finish_debug_paste(&mut self, len: usize, end: PasteEnd) -> bool {
        match end {
            PasteEnd::Marker => self.record_debug_paste(len),
            PasteEnd::Abandoned => {
                let row = self.debug_event_row(
                    "Paste",
                    &format!("{len} bytes (its end marker never arrived)"),
                );
                self.push_debug_rows(vec![row]);
            }
        }
        false
    }

    /// Log a paste of `bytes` content bytes, which the debugger counts and
    /// never shows.
    pub(super) fn record_debug_paste(&mut self, bytes: usize) {
        let row = self.debug_event_row("Paste", &format!("{bytes} bytes"));
        self.push_debug_rows(vec![row]);
    }

    /// Log a key, or close the debugger on an unmodified Escape; `bytes` is `None`
    /// when crossterm decoded it before the reader saw the bytes.
    pub(super) fn record_debug_key(&mut self, key: KeyEvent, bytes: Option<&[u8]>) {
        if closes_input_debugger(&key) {
            self.close_input_debugger();
            return;
        }
        let rows = self.debug_key_rows(key, bytes);
        self.push_debug_rows(rows);
    }

    pub(super) fn input_debugger_open(&self) -> bool {
        matches!(self.prompt, PromptState::DebugInput { .. })
    }

    /// Close the debugger. Its reader ends with the read the closing key came
    /// in, which leaves the rest of that read for the next reader.
    fn close_input_debugger(&mut self) {
        self.prompt = PromptState::None;
    }

    /// Append rows to the open debugger's log, keeping its cap and pinning the
    /// newest row on screen.
    fn push_debug_rows(&mut self, rows: Vec<Line<'static>>) {
        if let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &mut self.prompt
        {
            lines.extend(rows);
            *scroll_offset = trim_debug_input_lines(lines);
        }
    }

    /// A one-row entry: the time, what it is, and what it says.
    fn debug_event_row(&self, what: &'static str, text: &str) -> Line<'static> {
        let mut spans = debug_row_prefix(&self.theme, what, RowStart::Now);
        spans.push(Span::styled(
            text.to_string(),
            Style::default().add_modifier(Modifier::BOLD),
        ));
        Line::from(spans)
    }

    /// What fires when `key` is pressed, in each scope; nothing on a release, and
    /// a key dux reads as another is named with what it fires.
    fn debug_fired_text(&self, key: KeyEvent) -> String {
        let Some(acted) = crate::key_encode::acted_on_key(key, self.extended_keys) else {
            return "(none: no action fires on a release)".to_string();
        };
        let resolved: Vec<String> = BindingScope::ALL
            .iter()
            .filter_map(|&scope| {
                self.bindings
                    .lookup(&acted, scope)
                    .map(|action| format!("{}: {}", scope.display_name(), action.config_name()))
            })
            .collect();
        let fired = if resolved.is_empty() {
            "(none)".to_string()
        } else {
            resolved.join(", ")
        };
        if acted.code == key.code && acted.modifiers == key.modifiers {
            fired
        } else {
            format!("dux reads it as {}: {fired}", key_label(acted))
        }
    }

    /// The two rows of a key entry: the time, label, what the label leaves out and
    /// what fires in each scope, then the bytes it came as.
    fn debug_key_rows(&self, key: KeyEvent, bytes: Option<&[u8]>) -> Vec<Line<'static>> {
        let label = escape_label(&key_label(key));
        let col = LABEL_COLUMN_WIDTH
            .max(display_width(&label))
            .max(bytes.map_or(0, |bytes| hex(bytes).len()));
        let mut spans = debug_row_prefix(&self.theme, "Key", RowStart::Now);
        spans.extend([
            Span::styled(
                pad_to_width(&label, col),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" │ "),
            Span::raw(key_details(&key)),
            Span::raw(" │ "),
            Span::styled(
                self.debug_fired_text(key),
                Style::default().add_modifier(Modifier::DIM),
            ),
        ]);
        vec![Line::from(spans), self.debug_bytes_row(bytes, col)]
    }

    /// The two rows of a sequence dux cannot read as a key.
    fn debug_undecodable_rows(&self, seq: &[u8]) -> Vec<Line<'static>> {
        let col = LABEL_COLUMN_WIDTH
            .max(display_width(CANNOT_READ))
            .max(hex(seq).len());
        let mut spans = debug_row_prefix(&self.theme, "Key", RowStart::Now);
        spans.push(Span::styled(
            pad_to_width(CANNOT_READ, col),
            Style::default().fg(self.theme.warning_fg),
        ));
        if let Some(hint) = undecodable_hint(seq, self.host_keys.host) {
            spans.push(Span::raw(" │ "));
            spans.push(Span::raw(hint));
        }
        vec![Line::from(spans), self.debug_bytes_row(Some(seq), col)]
    }

    /// The bytes row: hex padded to `col`, the width of the row above, then
    /// caret notation; or that the bytes were not seen.
    fn debug_bytes_row(&self, bytes: Option<&[u8]>, col: usize) -> Line<'static> {
        let mut spans = debug_row_prefix(&self.theme, "Bytes", RowStart::Gutter);
        match bytes {
            Some(bytes) => {
                spans.push(Span::raw(pad_to_width(&hex(bytes), col)));
                spans.push(Span::raw(" │ "));
                spans.push(Span::styled(
                    caret(bytes),
                    Style::default().add_modifier(Modifier::DIM),
                ));
            }
            None => spans.push(Span::styled(
                BYTES_NOT_SEEN,
                Style::default().add_modifier(Modifier::DIM),
            )),
        }
        Line::from(spans)
    }

    pub(super) fn handle_resource_monitor_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if let PromptState::ResourceMonitor {
            scroll_offset,
            selected_row,
            expanded,
            rows,
            ..
        } = &mut self.prompt
        {
            // Resolve the advertised close action, while Escape remains an
            // unconditional way out if the configured binding is unusable.
            let action = self
                .bindings
                .lookup(&key, BindingScope::Dialog)
                .or_else(|| self.bindings.lookup(&key, BindingScope::Palette));
            if key.code == KeyCode::Esc || matches!(action, Some(Action::CloseOverlay)) {
                self.prompt = PromptState::None;
                return Some(false);
            }
            let visual = build_visual_rows(rows, expanded);
            let max_row = visual.len().saturating_sub(1);
            // Row movement follows picker bindings. Paging and extremes remain
            // literal because no dialog or palette actions represent them.
            if matches!(action, Some(Action::MoveUp)) {
                *selected_row = selected_row.saturating_sub(1);
                *scroll_offset = usize_to_u16_wrapping((*selected_row).saturating_sub(5));
                return Some(false);
            }
            if matches!(action, Some(Action::MoveDown)) {
                *selected_row = (*selected_row + 1).min(max_row);
                *scroll_offset = usize_to_u16_wrapping((*selected_row).saturating_sub(5));
                return Some(false);
            }
            match key.code {
                KeyCode::PageUp => {
                    *selected_row = selected_row.saturating_sub(10);
                }
                KeyCode::PageDown => {
                    *selected_row = (*selected_row + 10).min(max_row);
                }
                KeyCode::Home => {
                    *selected_row = 0;
                }
                KeyCode::End => {
                    *selected_row = max_row;
                }
                _ if matches!(action, Some(Action::Confirm))
                    || matches!(key.code, KeyCode::Enter | KeyCode::Char(' ')) =>
                {
                    if let Some(VisualRow::Parent(idx)) = visual.get(*selected_row) {
                        let stat = &rows[*idx];
                        // A leaf's only child is itself; only a real breakdown
                        // may expand, matching the rendered affordance.
                        if let Some(pid) = stat.pid
                            && stat.has_breakdown()
                            && !expanded.remove(&pid)
                        {
                            expanded.insert(pid);
                        }
                    }
                }
                _ => {}
            }
            *scroll_offset = usize_to_u16_wrapping((*selected_row).saturating_sub(5));
            return Some(false);
        }

        None
    }

    /// A key crossterm decoded while the debugger is open: one queued before
    /// it took over reading, kind and all. Its bytes were never seen.
    pub(super) fn handle_debug_input_prompt_key(&mut self, key: KeyEvent) -> Option<bool> {
        if !self.input_debugger_open() {
            return None;
        }
        self.record_debug_key(key, None);
        Some(false)
    }

    pub(super) fn handle_resource_monitor_mouse(
        &mut self,
        mouse: MouseEvent,
        press: PressPlace,
    ) -> Option<bool> {
        let PromptState::ResourceMonitor {
            scroll_offset,
            selected_row,
            expanded,
            rows,
            ..
        } = &mut self.prompt
        else {
            return None;
        };
        if press == PressPlace::Outside {
            return None;
        }

        let visual = build_visual_rows(rows, expanded);
        let max_row = visual.len().saturating_sub(1);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let OverlayMouseLayout::ResourceMonitor {
                    list,
                    items,
                    offset,
                } = self.overlay_layout.active
                    && let Some(index) =
                        Self::overlay_row_at(list, offset, items, mouse.column, mouse.row)
                {
                    *selected_row = index;
                    if let Some(VisualRow::Parent(row_idx)) = visual.get(index) {
                        let stat = &rows[*row_idx];
                        if let Some(pid) = stat.pid
                            && stat.has_breakdown()
                            && !expanded.remove(&pid)
                        {
                            expanded.insert(pid);
                        }
                    }
                }
            }
            MouseEventKind::ScrollUp => {
                *selected_row = selected_row.saturating_sub(3);
            }
            MouseEventKind::ScrollDown => {
                *selected_row = (*selected_row + 3).min(max_row);
            }
            _ => {}
        }
        *scroll_offset = usize_to_u16_wrapping((*selected_row).saturating_sub(5));
        Some(false)
    }

    pub(super) fn handle_debug_input_mouse(
        &mut self,
        mouse: MouseEvent,
        press: PressPlace,
    ) -> Option<bool> {
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &mut self.prompt
        else {
            return None;
        };
        if press == PressPlace::Outside {
            return None;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => {
                // At the bottom the offset names the pinned sentinel, so the
                // notch starts from the log's top row rather than one past it.
                let bottom = match self.overlay_layout.active {
                    OverlayMouseLayout::DebugInput { log } => {
                        usize_to_u16_wrapping(lines.len().saturating_sub(usize::from(log.height)))
                    }
                    _ => usize_to_u16_wrapping(lines.len()),
                };
                *scroll_offset = (*scroll_offset).min(bottom).saturating_sub(wheel_lines());
                return Some(false);
            }
            MouseEventKind::ScrollDown => {
                *scroll_offset = scroll_offset
                    .saturating_add(wheel_lines::<u16>())
                    .min(u16::try_from(lines.len()).unwrap_or(u16::MAX));
                return Some(false);
            }
            _ => {}
        }

        // `MouseEventKind`'s debug text is ASCII, so padding by characters is
        // padding by cells.
        let kind_label = format!("{:?}", mouse.kind);
        let width = super::debug_input::LABEL_COLUMN_WIDTH;
        let mut spans = super::debug_input::debug_row_prefix(
            &self.theme,
            "Mouse",
            super::debug_input::RowStart::Now,
        );
        spans.extend([
            Span::styled(
                format!("{kind_label:<width$}"),
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw(" │ "),
            Span::styled(
                format!("col={} row={}", mouse.column, mouse.row),
                Style::default().add_modifier(Modifier::DIM),
            ),
        ]);
        lines.push(Line::from(spans));
        *scroll_offset = trim_debug_input_lines(lines);
        Some(false)
    }
}

/// A key's label as the bindings write it.
fn key_label(key: KeyEvent) -> String {
    let combination = crokey::KeyCombination::from(key).normalized();
    crate::keybindings::display_format().to_string(combination)
}

/// An unmodified Escape closes the debugger, so no binding traps anyone in it; a
/// modified Escape and a release are recorded as keys.
fn closes_input_debugger(key: &KeyEvent) -> bool {
    key.code == KeyCode::Esc && key.modifiers.is_empty() && key.kind != KeyEventKind::Release
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    use chrono::Local;
    use ratatui::text::{Line, Span};

    use super::{
        BYTES_ROW_GUTTER, DEBUG_INPUT_MAX_LINES, DEBUG_TIME_FORMAT, UNFINISHED_PASTE_WAIT, caret,
        escape_label, hex, key_details, key_label, trim_debug_input_lines, undecodable_hint,
    };
    use crate::app::components::wrap_lines::display_width;
    use crate::app::test_support::{
        app_with_minimized_typeable_caret_child, bindings_with_overrides, debugger_rows,
        default_bindings, install_resource_monitor_overlay, mouse, open_input_debugger,
        palette_selection, send_key_event, tap, tap_center, test_app, wait_for_grid_row,
    };
    use crate::app::text_input::TextInput;
    use crate::app::{
        App, FocusPane, InputTarget, ProcessInfo, PromptState, ResourceKind, ResourceStats,
        RunInputReader,
    };
    use crate::host_keys::{Host, TmuxReport};
    use crate::key_decode::decode_key;
    use crate::keybindings::Action;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};

    fn open(app: &mut App) {
        app.prompt = PromptState::DebugInput {
            lines: Vec::new(),
            scroll_offset: 0,
        };
    }

    fn log_rows(app: &App) -> Vec<String> {
        let PromptState::DebugInput { lines, .. } = &app.prompt else {
            panic!("expected the input debugger");
        };
        lines.iter().map(ToString::to_string).collect()
    }

    /// The display column the `n`th divider (from 0) of `row` starts at.
    fn divider_column(row: &str, n: usize) -> usize {
        let (at, _) = row
            .match_indices('│')
            .nth(n)
            .unwrap_or_else(|| panic!("divider {n} in {row:?}"));
        display_width(&row[..at])
    }

    #[test]
    fn bytes_show_in_hex_and_in_caret_notation() {
        assert_eq!(hex(b"\x1b[13;2u"), "1b 5b 31 33 3b 32 75");
        assert_eq!(caret(b"\x1b[13;2u"), "^[[13;2u");
        assert_eq!(caret(b"\x00\x0d\x7f"), "^@^M^?");
        assert_eq!(caret(b"\x07"), "^G");
        assert_eq!(caret("é".as_bytes()), "é");
        assert_eq!(caret(b"\xff"), "\\xff");
        // A C1 control and a direction override would draw as nothing.
        assert_eq!(caret("\u{85}".as_bytes()), "\\u{85}");
        assert_eq!(caret("\u{202e}".as_bytes()), "\\u{202e}");
        // A key whose code point is a control character shows it, rather
        // than the caret spelling of a different key.
        let bell = decode_key(b"\x1b[7u").expect("a csi-u key");
        assert_eq!(escape_label(&key_label(bell)), "\\u{7}");
    }

    #[test]
    fn the_xterm_format_hint_names_tmux_only_on_a_verified_tmux() {
        let xterm = b"\x1b[27;2;13~";
        let under_tmux = undecodable_hint(xterm, Host::Tmux).expect("a hint under tmux");
        assert!(under_tmux.starts_with("tmux sent this"), "{under_tmux}");
        let elsewhere = undecodable_hint(xterm, Host::Terminal).expect("a hint elsewhere");
        assert!(
            elsewhere.starts_with("this is xterm's modifyOtherKeys format"),
            "{elsewhere}"
        );
        assert!(!elsewhere.contains("tmux sent"), "{elsewhere}");
        let setting = "set -s extended-keys-format csi-u";
        let reason = TmuxReport::XtermFormat.reason().expect("a reason");
        for text in [under_tmux, elsewhere, reason.as_str()] {
            assert!(text.contains(setting), "{text}");
        }
        for host in [Host::Tmux, Host::Terminal] {
            assert!(undecodable_hint(b"\x1b[200;5u", host).is_none());
        }
    }

    #[test]
    fn the_details_name_the_kind_and_what_the_label_leaves_out() {
        // Shift, Hyper, Meta, Caps Lock and Num Lock (1 + 16 + 32 + 64 + 128).
        let release = decode_key(b"\x1b[97;241:3u").expect("a csi-u key");
        assert_eq!(
            key_details(&release),
            "release, Hyper, Meta, Caps Lock, Num Lock"
        );
        let repeat = decode_key(b"\x1b[97;1:2u").expect("a csi-u key");
        assert_eq!(key_details(&repeat), "repeat");
    }

    /// Both rows of an entry put their dividers in the same columns, a wide
    /// label included, a mouse row lines up with a key row, and ordinary
    /// keys of different byte lengths share their divider column.
    #[test]
    fn an_entry_s_two_rows_keep_their_dividers_in_line() {
        assert_eq!(
            display_width(&Local::now().format(DEBUG_TIME_FORMAT).to_string()),
            BYTES_ROW_GUTTER.len()
        );
        let mut app = test_app(default_bindings());
        open(&mut app);
        for seq in [
            &b"\x1b[13;2u"[..],
            b"\x1b[27;2;13~",
            "\x1b[12354u".as_bytes(),
        ] {
            app.record_debug_input_bytes(seq);
        }
        app.record_debug_input_bytes(b"\x1b[<0;5;5M");
        let rows = log_rows(&app);
        assert_eq!(rows.len(), 7, "{rows:#?}");
        assert!(rows[4].contains('あ'), "{rows:#?}");
        for entry in rows[..6].chunks(2) {
            assert_eq!(
                divider_column(&entry[0], 2),
                divider_column(&entry[1], 2),
                "{entry:#?}"
            );
        }
        assert!(rows[6].contains("Mouse"), "{rows:#?}");
        assert_eq!(divider_column(&rows[6], 1), divider_column(&rows[0], 1));

        app.record_debug_input_bytes(b"a");
        app.record_debug_input_bytes(b"\x01");
        let rows = log_rows(&app);
        assert_eq!(rows.len(), 11, "{rows:#?}");
        for row in [&rows[7], &rows[9]] {
            assert_eq!(
                divider_column(row, 2),
                divider_column(&rows[0], 2),
                "{rows:#?}"
            );
        }
    }

    /// A cut that lands between a key row and its bytes row takes the bytes
    /// row too, so the log never opens on half an entry.
    #[test]
    fn trimming_never_leaves_a_bytes_row_at_the_top() {
        let bytes_row = || Line::from(vec![Span::raw(BYTES_ROW_GUTTER), Span::raw(" │ ")]);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for index in 0..=DEBUG_INPUT_MAX_LINES / 2 {
            lines.push(Line::raw(format!("key {index}")));
            lines.push(bytes_row());
        }
        lines.push(Line::raw("focus"));
        assert!(super::is_bytes_row(
            &lines[lines.len() - DEBUG_INPUT_MAX_LINES]
        ));
        let offset = trim_debug_input_lines(&mut lines);
        assert!(!super::is_bytes_row(&lines[0]), "{:?}", lines[0]);
        assert_eq!(lines[0].to_string(), "key 2");
        assert_eq!(usize::from(offset), lines.len());
    }

    /// A paste longer than one read is counted across reads as one paste.
    #[test]
    fn a_paste_split_across_reads_is_one_paste() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[200~abc");
        app.record_debug_input_bytes(b"defg");
        app.record_debug_input_bytes(b"\x1b[201~");
        let rows = log_rows(&app);
        assert_eq!(rows.len(), 1, "{rows:#?}");
        assert!(
            rows[0].contains("Paste") && rows[0].contains("7 bytes"),
            "{rows:#?}"
        );
    }

    /// A lone `ESC [` (Alt-[ from a classic terminal) is its own entry once
    /// the ambiguity passes, never glued to the next key.
    #[test]
    fn a_lone_csi_introducer_is_released_on_the_timeout() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[");
        assert_eq!(log_rows(&app), Vec::<String>::new());
        app.record_debug_input_bytes(b"");
        app.record_debug_input_bytes(b"a");
        let rows = log_rows(&app);
        assert_eq!(rows.len(), 4, "{rows:#?}");
        assert!(rows[0].contains("dux cannot read this key"), "{rows:#?}");
        assert!(rows[1].contains("1b 5b "), "{rows:#?}");
        assert!(
            rows[3].contains("61 ") && !rows[3].contains("1b"),
            "{rows:#?}"
        );
    }

    /// Two Escapes with nothing after them once the ambiguity passes are
    /// Alt-Esc, which is recorded; an Escape before a mouse report is still
    /// an Escape, which closes.
    #[test]
    fn a_classic_alt_escape_is_recorded_rather_than_closing() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b\x1b");
        app.record_debug_input_bytes(b"");
        assert!(app.input_debugger_open());
        let rows = log_rows(&app);
        assert!(rows[0].contains("Alt-Esc"), "{rows:#?}");
        assert!(rows[1].contains("1b 1b "), "{rows:#?}");
        app.record_debug_input_bytes(b"\x1b\x1b[<0;1;1M");
        assert!(!app.input_debugger_open());
    }

    /// The bindings column says what fires: nothing on a release, and Esc's
    /// actions for Ctrl-[ with extended keys on, which does not close the
    /// debugger.
    #[test]
    fn the_bindings_column_says_what_fires() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[97;5:3u");
        let rows = log_rows(&app);
        assert!(
            rows[0].contains("release") && rows[0].contains("(none: no action fires on a release)"),
            "{rows:#?}"
        );

        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        app.record_debug_input_bytes(b"\x1b[91;5u");
        assert!(app.input_debugger_open());
        let rows = log_rows(&app);
        assert!(rows[2].contains("dux reads it as Esc: "), "{rows:#?}");
    }

    /// Read what the debugger left unread the way the windowed interface reads
    /// it, after `more` arrives.
    fn read_on(app: &mut App, more: &[u8]) {
        if !more.is_empty() {
            app.terminal_input.push_read(more);
        }
        while let Some(event) = app.terminal_input.next_event() {
            assert!(!app.handle_terminal_event(event));
        }
    }

    /// Bytes after the closing Escape in the same read reach the main UI: a
    /// focus report is applied, and a paste is a paste, not keys.
    #[test]
    fn what_follows_the_closing_escape_reaches_the_main_ui() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        assert!(
            app.terminal_focus
                .should_stamp_viewed(Instant::now(), Duration::ZERO)
        );
        app.record_debug_input_bytes(b"\x1b[27u\x1b[O");
        assert!(!app.input_debugger_open());
        read_on(&mut app, b"");
        assert!(
            !app.terminal_focus
                .should_stamp_viewed(Instant::now(), Duration::ZERO),
            "the focus report reached the focus state"
        );

        // A newline in a paste joins the filter's text with a space; as keys
        // it would be an Enter.
        app.agent_filter = Some(TextInput::new());
        app.focus = FocusPane::Left;
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[27u\x1b[200~h\ni\x1b[201~");
        read_on(&mut app, b"");
        assert_eq!(
            app.agent_filter.as_ref().map(|f| f.text.as_str()),
            Some("h i")
        );

        // A paste whose end arrives in a later read is still one paste.
        app.agent_filter = Some(TextInput::new());
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[27u\x1b[200~h\ni");
        assert_eq!(app.run_input_reader(), RunInputReader::Structured);
        read_on(&mut app, b"\x1b[201~");
        assert_eq!(
            app.agent_filter.as_ref().map(|f| f.text.as_str()),
            Some("h i")
        );
        assert!(app.debug_raw_input.paste.is_none());
        assert!(!app.debug_raw_input.reading);
    }

    /// A paste's end marker split across reads, with the ambiguity timeout
    /// passing between them, still ends the paste: the held start of the
    /// marker is never released as content.
    #[test]
    fn a_paste_end_marker_split_by_the_timeout_still_ends_the_paste() {
        for (first, second) in [(&b"\x1b["[..], &b"201~"[..]), (b"\x1b", b"[201~")] {
            let mut app = test_app(default_bindings());
            open(&mut app);
            app.record_debug_input_bytes(&[b"\x1b[200~abc", first].concat());
            app.record_debug_input_bytes(b"");
            app.record_debug_input_bytes(second);
            assert!(app.debug_raw_input.paste.is_none(), "{first:?}");
            let rows = log_rows(&app);
            assert_eq!(rows.len(), 1, "{rows:#?}");
            assert!(
                rows[0].contains("Paste") && rows[0].contains("3 bytes"),
                "{rows:#?}"
            );
            app.record_debug_input_bytes(b"\x1b");
            app.record_debug_input_bytes(b"");
            assert!(!app.input_debugger_open());
        }
    }

    /// A key split across reads right after the closing Escape reaches the
    /// main UI as that key, not as its last byte typed on its own.
    #[test]
    fn a_key_split_after_the_closing_escape_reaches_the_main_ui_whole() {
        let mut app = test_app(default_bindings());
        app.agent_filter = Some(TextInput::with_text("ab".to_owned()));
        app.focus = FocusPane::Left;
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b[27u\x1b[");
        assert!(!app.input_debugger_open());
        assert_eq!(app.run_input_reader(), RunInputReader::Structured);
        assert!(!app.debug_raw_input.reading);
        read_on(&mut app, b"D");
        let filter = app.agent_filter.as_ref().expect("the filter");
        assert_eq!((filter.text.as_str(), filter.cursor), ("ab", 1));
    }

    /// A second Escape that ends a read can start the next key: the first
    /// Escape closes and the Left arrow reaches the main UI.
    #[test]
    fn a_second_escape_can_start_the_next_key() {
        let mut app = test_app(default_bindings());
        app.agent_filter = Some(TextInput::with_text("ab".to_owned()));
        app.focus = FocusPane::Left;
        open(&mut app);
        app.record_debug_input_bytes(b"\x1b\x1b");
        app.record_debug_input_bytes(b"[D");
        assert!(!app.input_debugger_open());
        read_on(&mut app, b"");
        let filter = app.agent_filter.as_ref().expect("the filter");
        assert_eq!((filter.text.as_str(), filter.cursor), ("ab", 1));
    }

    /// The debugger reads before the agent under it, and only while it is open.
    #[test]
    fn the_debugger_s_reader_wins_over_the_agent_under_it() {
        let mut app = test_app(default_bindings());
        app.input_target = InputTarget::Agent;
        open(&mut app);
        assert_eq!(app.run_input_reader(), RunInputReader::Debugger);
        app.prompt = PromptState::None;
        assert_eq!(app.run_input_reader(), RunInputReader::Forwarding);
    }

    /// The real reader, over a socket: a key is recorded with its bytes, and
    /// a lone Escape closes once the ambiguity passes.
    #[test]
    fn the_reader_records_a_key_and_a_lone_escape_closes() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        let (reader, mut writer) = UnixStream::pair().expect("a socket pair");
        writer.write_all(b"\x1b[108;6u").expect("write");
        assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
        let rows = log_rows(&app);
        assert_eq!(rows.len(), 2, "{rows:#?}");
        assert!(rows[1].contains("1b 5b 31 30 38 3b 36 75"), "{rows:#?}");
        writer.write_all(b"\x1b").expect("write");
        assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
        assert!(!app.input_debugger_open());
    }

    /// A paste whose end marker never comes is finished after a quiet
    /// second, so Escape closes the debugger again.
    #[test]
    fn an_unfinished_paste_is_logged_after_a_quiet_second() {
        let mut app = test_app(default_bindings());
        open(&mut app);
        let (reader, mut writer) = UnixStream::pair().expect("a socket pair");
        writer.write_all(b"\x1b[200~abc").expect("write");
        assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
        let paste = app.debug_raw_input.paste.as_mut().expect("a paste is open");
        assert_eq!(paste.len, 3);
        paste.last -= UNFINISHED_PASTE_WAIT;
        assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
        assert!(app.debug_raw_input.paste.is_none());
        let rows = log_rows(&app);
        let last = rows.last().expect("a row");
        assert!(
            last.contains("Paste") && last.contains("3 bytes (its end marker never arrived)"),
            "{rows:#?}"
        );
        writer.write_all(b"\x1b").expect("write");
        assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
        assert!(!app.input_debugger_open());
    }

    /// What follows the closing Escape in its read, a paste that has not ended
    /// or a lone UTF-8 lead byte included, is left whole for the next reader,
    /// and the debugger's reader lets go at once.
    #[test]
    fn the_rest_of_the_closing_read_is_left_for_the_next_reader() {
        for rest in [&b"\x1b[200~h\ni"[..], b"\xe9", b"\x1b["] {
            let mut app = test_app(default_bindings());
            open(&mut app);
            let (reader, mut writer) = UnixStream::pair().expect("a socket pair");
            writer
                .write_all(&[&b"\x1b[27u"[..], rest].concat())
                .expect("write");
            assert!(!app.poll_debug_raw_input(reader.as_fd()).expect("poll"));
            assert!(!app.input_debugger_open());
            assert!(!app.debug_raw_input.reading);
            assert!(app.debug_raw_input.paste.is_none());
            assert_eq!(app.run_input_reader(), RunInputReader::Structured);
            assert_eq!(app.terminal_input.take_bytes(), rest);
        }
    }

    /// The debugger's reader never types into a program, even over a live,
    /// typeable agent.
    #[test]
    fn the_input_debugger_writes_nothing_to_the_agent_under_it() {
        let mut app = app_with_minimized_typeable_caret_child("");
        app.set_extended_keys(crate::keybindings::ExtendedKeys::On);
        open_input_debugger(&mut app);
        app.record_debug_input_bytes(b"\x1b[108;6uab\x1b[13;2u\x1b[200~text\x1b[201~");
        app.record_debug_input_bytes(b"\x1b[27u");
        assert!(matches!(app.prompt, PromptState::None));
        tap_center(&mut app, KeyCode::Char('z'), KeyModifiers::NONE);
        wait_for_grid_row(&mut app, "READYz");
    }
    #[test]
    fn the_input_debugger_keeps_only_its_newest_lines_and_stays_pinned() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: Vec::new(),
            scroll_offset: 0,
        };
        for _ in 0..crate::app::debug_input::DEBUG_INPUT_MAX_LINES + 10 {
            app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
                .unwrap();
        }
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("the debugger stays open");
        };
        assert_eq!(lines.len(), crate::app::debug_input::DEBUG_INPUT_MAX_LINES);
        assert_eq!(
            usize::from(*scroll_offset),
            lines.len(),
            "the newest line stays on screen"
        );
    }

    #[test]
    fn mouse_click_resource_monitor_parent_row_toggles_expansion() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 3,
                    children: vec![
                        ProcessInfo {
                            name: "node".into(),
                            pid: 101,
                            cpu_percent: 3.0,
                            rss_bytes: 512,
                            is_root: false,
                        },
                        ProcessInfo {
                            name: "claude".into(),
                            pid: 102,
                            cpu_percent: 2.0,
                            rss_bytes: 256,
                            is_root: false,
                        },
                    ],
                },
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Total,
                    label: "TOTAL".into(),
                    pid: None,
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 4,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 7));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                expanded,
                ..
            } => {
                assert_eq!(*selected_row, 1);
                assert!(expanded.contains(&100), "agent row should expand on click");
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    /// Clicking a LEAF row must not expand it: its `children` holds only the
    /// root itself, so expanding would show a duplicate of the row just clicked.
    #[test]
    fn mouse_click_resource_monitor_leaf_row_does_not_expand() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 1,
                    // The collector always includes the root, so this is what a
                    // leaf target actually looks like on the wire.
                    children: vec![ProcessInfo {
                        name: "claude".into(),
                        pid: 100,
                        cpu_percent: 5.0,
                        rss_bytes: 1024,
                        is_root: true,
                    }],
                },
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Total,
                    label: "TOTAL".into(),
                    pid: None,
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 2,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 15, 7));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                expanded,
                ..
            } => {
                assert_eq!(*selected_row, 1, "the click still selects the row");
                assert!(
                    !expanded.contains(&100),
                    "a leaf row must not expand: its only child is itself"
                );
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    #[test]
    fn resource_monitor_wheel_moves_selection_and_keeps_it_visible() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::ResourceMonitor {
            rows: (0..10)
                .map(|index| ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: format!("row {index}"),
                    pid: None,
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                })
                .collect(),
            scroll_offset: 0,
            selected_row: 4,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        install_resource_monitor_overlay(&mut app, 10);

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 15, 8));

        match &app.prompt {
            PromptState::ResourceMonitor {
                selected_row,
                scroll_offset,
                ..
            } => {
                assert_eq!(*selected_row, 7);
                assert_eq!(*scroll_offset, 2);
            }
            other => panic!("expected resource monitor prompt, got {other:?}"),
        }
    }

    #[test]
    fn debug_input_wheel_scrolls_without_logging_then_click_logs_coordinates() {
        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: (0..5)
                .map(|index| Line::raw(format!("event {index}")))
                .collect(),
            scroll_offset: 0,
        };

        app.handle_mouse(mouse(MouseEventKind::ScrollDown, 12, 7));
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 5);
        assert_eq!(*scroll_offset, 3);

        app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), 12, 7));
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 6);
        assert_eq!(*scroll_offset, 6);
        let recorded = lines.last().expect("mouse event line").to_string();
        assert!(recorded.contains("Down(Left)"));
        assert!(recorded.contains("col=12 row=7"));

        // The same gestures as raw SGR reports through the debugger's own
        // reader (1-based on the wire).
        app.prompt = PromptState::DebugInput {
            lines: (0..5)
                .map(|index| Line::raw(format!("event {index}")))
                .collect(),
            scroll_offset: 0,
        };
        app.record_debug_input_bytes(b"\x1b[<65;13;8M");
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 5);
        assert_eq!(*scroll_offset, 3);
        app.record_debug_input_bytes(b"\x1b[<0;13;8M");
        let PromptState::DebugInput {
            lines,
            scroll_offset,
        } = &app.prompt
        else {
            panic!("expected debug-input prompt");
        };
        assert_eq!(lines.len(), 6);
        assert_eq!(*scroll_offset, 6);
        let recorded = lines.last().expect("mouse event line").to_string();
        assert!(recorded.contains("Down(Left)"));
        assert!(recorded.contains("col=12 row=7"));
    }

    fn resource_monitor_prompt() -> PromptState {
        PromptState::ResourceMonitor {
            rows: Vec::new(),
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        }
    }

    /// No action fires on a key release (crokey drops the kind, so it would
    /// fire twice), a repeat counts as a press, and the input debugger still
    /// sees the release for what it is.
    #[test]
    fn a_release_fires_nothing_a_repeat_acts_and_the_debugger_records_a_release() {
        let mut app = test_app(default_bindings());
        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Release,
        );
        assert!(
            matches!(app.prompt, PromptState::None),
            "a release opens nothing"
        );

        send_key_event(
            &mut app,
            KeyCode::Char('p'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Press,
        );
        let before = palette_selection(&app);
        send_key_event(
            &mut app,
            KeyCode::Down,
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Repeat,
        );
        assert_eq!(
            palette_selection(&app),
            before + 1,
            "a held key's repeat moves on"
        );

        let mut app = test_app(default_bindings());
        app.prompt = PromptState::DebugInput {
            lines: Vec::new(),
            scroll_offset: 0,
        };
        send_key_event(
            &mut app,
            KeyCode::Char('x'),
            KeyModifiers::NONE,
            crossterm::event::KeyEventKind::Release,
        );
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 2, "the debugger records the release: {rows:#?}");
        assert!(rows[0].contains("release"), "{rows:#?}");
    }

    /// The debugger reads the terminal's raw bytes itself, with no agent
    /// selected: each key shows its label, its kind and its bytes, a key that
    /// reaches it already decoded shows with its bytes not seen, and only an
    /// unmodified Escape closes it.
    #[test]
    fn debug_input_records_a_key_then_escape_closes_it() {
        let mut app = test_app(default_bindings());
        app.selected_left = 0;
        assert!(app.selected_session().is_none());
        open_input_debugger(&mut app);

        assert!(
            !app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(
                KeyCode::Char('x'),
                KeyModifiers::NONE,
            )))
        );
        assert!(!app.record_debug_input_bytes(b"\x1b[108;6u"));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 4, "two entries of two rows each: {rows:#?}");
        assert!(rows[0].contains(" x "), "{rows:#?}");
        assert!(rows[1].contains("(bytes not seen)"), "{rows:#?}");
        assert!(rows[2].contains("Ctrl-Shift-l"), "{rows:#?}");
        assert!(rows[2].contains("press"), "{rows:#?}");
        assert!(rows[3].contains("1b 5b 31 30 38 3b 36 75"), "{rows:#?}");
        assert!(rows[3].contains("^[[108;6u"), "{rows:#?}");

        // tmux's xterm format: dux cannot read it, and says what fixes it.
        app.record_debug_input_bytes(b"\x1b[27;2;13~");
        let rows = debugger_rows(&app);
        assert!(rows[4].contains("dux cannot read this key"), "{rows:#?}");
        assert!(
            rows[4].contains("set -s extended-keys-format csi-u"),
            "{rows:#?}"
        );
        assert!(
            rows[5].contains("1b 5b 32 37 3b 32 3b 31 33 7e"),
            "{rows:#?}"
        );

        // A modified Escape is a key to inspect, raw or structured.
        app.record_debug_input_bytes(b"\x1b[27;5u");
        app.handle_terminal_event(crossterm::event::Event::Key(KeyEvent::new(
            KeyCode::Esc,
            KeyModifiers::CONTROL,
        )));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 10, "{rows:#?}");
        assert!(
            rows[6].contains("Ctrl-Esc") && rows[8].contains("Ctrl-Esc"),
            "{rows:#?}"
        );

        // A device report is a reply to dux's own query, not a key; a focus
        // report is logged and applied; a paste is counted, raw or structured.
        app.record_debug_input_bytes(b"\x1b[?62;22c\x1b[?1u");
        assert_eq!(debugger_rows(&app).len(), 10);
        app.record_debug_input_bytes(b"\x1b[O");
        assert!(
            !app.terminal_focus
                .should_stamp_viewed(std::time::Instant::now(), std::time::Duration::ZERO),
            "the focus report reached the focus state"
        );
        app.record_debug_input_bytes(b"\x1b[200~hello world!\x1b[201~");
        app.handle_terminal_event(crossterm::event::Event::Paste("pasted".to_string()));
        let rows = debugger_rows(&app);
        assert_eq!(rows.len(), 13, "{rows:#?}");
        assert!(rows[10].contains("Focus lost"), "{rows:#?}");
        assert!(
            rows[11].contains("Paste") && rows[11].contains("12 bytes"),
            "{rows:#?}"
        );
        assert!(
            rows[12].contains("Paste") && rows[12].contains("6 bytes"),
            "{rows:#?}"
        );

        // A lone Escape waits out the ambiguity, then closes.
        app.record_debug_input_bytes(b"\x1b");
        assert!(
            app.input_debugger_open(),
            "a lone Escape waits for the timeout"
        );
        app.record_debug_input_bytes(b"");
        assert!(matches!(app.prompt, PromptState::None));

        open_input_debugger(&mut app);
        app.record_debug_input_bytes(b"\x1b[27u");
        assert!(matches!(app.prompt, PromptState::None));
    }

    #[test]
    fn the_resource_monitor_closes_on_the_key_its_footer_names() {
        let mut app = test_app(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.prompt = resource_monitor_prompt();
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL))
            .expect("handle rebound close");
        assert!(
            matches!(app.prompt, PromptState::None),
            "the resource monitor must honour the close key it advertises"
        );
    }

    /// Esc stays wired as well, unconditionally: a broken or hostile rebind
    /// must never be able to trap the user inside a full-screen report.
    #[test]
    fn the_resource_monitor_keeps_escape_as_a_hardcoded_way_out() {
        let mut app = test_app(bindings_with_overrides(&[(
            Action::CloseOverlay,
            &["ctrl-q"],
        )]));
        app.prompt = resource_monitor_prompt();
        tap(&mut app, KeyCode::Esc);
        assert!(matches!(app.prompt, PromptState::None));
    }

    /// The resource monitor's row cursor must answer to the movement BINDINGS,
    /// like every other list in dux, so a user who rebound movement keeps it
    /// here too.
    #[test]
    fn the_resource_monitor_row_cursor_answers_to_the_movement_bindings() {
        let mut app = test_app(bindings_with_overrides(&[
            (Action::MoveDown, &["ctrl-n"]),
            (Action::MoveUp, &["ctrl-e"]),
        ]));
        app.prompt = PromptState::ResourceMonitor {
            rows: vec![
                ResourceStats {
                    id: None,
                    kind: ResourceKind::Dux,
                    label: "dux".into(),
                    pid: Some(1),
                    cpu_percent: 0.0,
                    rss_bytes: 0,
                    process_count: 1,
                    children: Vec::new(),
                },
                ResourceStats {
                    id: Some("s1".into()),
                    kind: ResourceKind::Agent,
                    label: "Agent".into(),
                    pid: Some(100),
                    cpu_percent: 5.0,
                    rss_bytes: 1024,
                    process_count: 1,
                    children: Vec::new(),
                },
            ],
            scroll_offset: 0,
            selected_row: 0,
            expanded: std::collections::HashSet::new(),
            last_refresh: std::time::Instant::now(),
            cpu_window: crate::app::CpuWindow::Full,
        };
        let selected = |app: &App| match &app.prompt {
            PromptState::ResourceMonitor { selected_row, .. } => *selected_row,
            other => panic!("expected the resource monitor, got {other:?}"),
        };

        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL))
            .expect("move down");
        assert_eq!(selected(&app), 1, "the bound key must move the cursor down");
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::CONTROL))
            .expect("move up");
        assert_eq!(selected(&app), 0, "the bound key must move the cursor up");
    }
}
